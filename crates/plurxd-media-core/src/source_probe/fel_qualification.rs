//! Per-title qualification of the reconstructed Profile 8.1, run inside the
//! title's Dolby Vision scan job (`title_work`), before its aggregate is
//! published. The job is already the once-per-title GPU/CPU analysis of every
//! Dolby Vision title, is listed in Activity with its node and a Cancel, and
//! is rerun by rotating its demand; the qualification adds no job type,
//! thread or schedule of its own (`docs/streaming/FEL-P81-RECONSTRUCTION.md`).
//!
//! Each sample window is rendered by the deployed helper three ways: the FEL
//! master (the reference) and the EL-dropped picture, both as 16-bit R'G'B',
//! and the composed 10-bit picture through the route's own actual encoder,
//! decoded back. Every child is a background job-owned process (listed in
//! Activity Processes, stopped with the job).

mod child_group;

use crate::dv_segment::RendererDecode;
use plurx_core::process::{source_lifetime::ArgumentProfile, ChildWork};
use plurx_core::transcode::dv_fel_qualification::{self as q, Lattice, WindowScore};
use plurx_core::transcode::dv_processing::DV_HELPER_EXIT_EL_PAIRING;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;

/// The reconstruction's own picture, before the served encode.
const FEL_RGB48_EXPORT: &str = plurx_core::transcode::dv_processing::FEL_RGB48_EXPORT;
/// The EL-dropped picture: base layer plus RPU, nothing composed.
const BASE_RGB48_EXPORT: &str = plurx_core::transcode::dv_processing::BASE_RGB48_EXPORT;
const YUV420P10_EXPORT: &str = q::FelRecipeOutput::EXPORT;
/// One render, encode or decode of one 2 s window. A 4K FEL window renders in
/// well under 30 s on the measured worker; a stuck child must not hold the
/// node's reconstruction slot for the job's whole lease.
const STAGE_DEADLINE: Duration = super::FEL_WINDOW_STAGE_DEADLINE;
/// The helper's bounded seek preroll, as in the streaming route.
const MAX_PREROLL: u16 = 512;
/// CPU threads one window stage's FFmpeg child runs, debited with the
/// renderer's: the main/demux-mux thread, one decoder thread (`-threads 1`)
/// and one filter thread (`-filter_threads 1`), which every consumer argv
/// pins. Stages run one at a time, so this is the qualification's whole
/// FFmpeg share.
pub(crate) const CONSUMER_THREADS: usize = 3;
/// The helper's trace (decoder report and per-picture rows) is a few
/// kilobytes per window; read at most this much of it.
const TRACE_LIMIT: u64 = 1 << 20;

/// An exact source timestamp `numerator / denominator` seconds.
pub(crate) type Instant = (i64, u32);

fn gcd(a: i128, b: i128) -> i128 {
    if b == 0 {
        a.abs()
    } else {
        gcd(b, a % b)
    }
}

fn reduced(numerator: i128, denominator: i128) -> Result<Instant, String> {
    let divisor = gcd(numerator, denominator).max(1);
    let (numerator, denominator) = (numerator / divisor, denominator / divisor);
    Ok((
        i64::try_from(numerator).map_err(|_| "window timestamp overflow")?,
        u32::try_from(denominator)
            .ok()
            .filter(|d| *d > 0 && *d <= i32::MAX as u32)
            .ok_or("window timestamp denominator exceeds the helper protocol")?,
    ))
}

fn parse_ratio(value: Option<&serde_json::Value>) -> Option<(u32, u32)> {
    let (numerator, denominator) = value?.as_str()?.split_once('/')?;
    let ratio = (numerator.parse().ok()?, denominator.parse().ok()?);
    (ratio.0 > 0 && ratio.1 > 0).then_some(ratio)
}

/// The selected video stream's raster, cadence and exact demux origin, from
/// the title's held probe document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Clock {
    pub(crate) video_index: u8,
    pub(crate) raster: (u32, u32),
    pub(crate) native_raster: (u32, u32),
    pub(crate) rate: (u32, u32),
    pub(crate) origin: Instant,
    /// The source's separate enhancement track, if it has one.
    pub(crate) enhancement_index: Option<u8>,
}

impl Clock {
    pub(crate) fn from_document(document: &serde_json::Value) -> Result<Self, String> {
        let video_index = super::dv_title::selected_video_index(document)
            .ok_or("unknown selected video stream")?;
        let stream = document
            .get("streams")
            .and_then(serde_json::Value::as_array)
            .and_then(|streams| {
                streams.iter().find(|stream| {
                    stream.get("index").and_then(serde_json::Value::as_u64)
                        == Some(u64::from(video_index))
                })
            })
            .ok_or("selected video stream is missing")?;
        let dimension = |key: &str| {
            stream
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .filter(|v| *v >= 64 && v % 2 == 0)
        };
        let raster = dimension("width")
            .zip(dimension("height"))
            .ok_or("selected video raster is unknown")?;
        let rate = parse_ratio(stream.get("avg_frame_rate"))
            .or_else(|| parse_ratio(stream.get("r_frame_rate")))
            .ok_or("selected video cadence is unknown")?;
        let tick =
            parse_ratio(stream.get("time_base")).ok_or("selected video time base is unknown")?;
        let start = stream
            .get("start_pts")
            .and_then(serde_json::Value::as_i64)
            .filter(|ticks| *ticks >= 0)
            .ok_or("selected video source origin is unobserved")?;
        let origin = reduced(i128::from(start) * i128::from(tick.0), i128::from(tick.1))?;
        Ok(Self {
            video_index,
            raster,
            native_raster: raster,
            rate,
            origin,
            enhancement_index: plurx_core::scan::dv_layers::enhancement_index(document),
        })
    }

    /// The window starting at `at_ms` into the title, snapped to the picture
    /// grid: its first and end source timestamps.
    pub(crate) fn window_at(&self, at_ms: i64) -> Result<(Instant, Instant), String> {
        if at_ms < 0 {
            return Err("window position is negative".into());
        }
        let (num, den) = (i128::from(self.rate.0), i128::from(self.rate.1));
        let first = i128::from(at_ms) * num / (den * 1000);
        let point = |frame: i128| {
            let (on, od) = (i128::from(self.origin.0), i128::from(self.origin.1));
            reduced(on * num + frame * den * od, od * num)
        };
        Ok((point(first)?, point(first + i128::from(q::WINDOW_FRAMES))?))
    }
}

/// The helper's argv for one bounded window, in the streaming route's
/// protocol: source fd 3, evidence directory fd 4, NUT output fd 5.
pub(crate) fn helper_args(
    clock: &Clock,
    window: (Instant, Instant),
    mode: &str,
    export: &str,
) -> Vec<String> {
    let fd = |n: u8| format!("/proc/self/fd/{n}");
    let ((start, sd), (end, ed)) = window;
    let (origin, od) = clock.origin;
    let mut args = vec![
        fd(3),
        fd(4),
        clock.video_index.to_string(),
        q::WINDOW_FRAMES.to_string(),
        clock.native_raster.0.to_string(),
        clock.native_raster.1.to_string(),
        "0".into(),
        "0".into(),
        "0".into(),
        "bt2020-pq-master-clip".into(),
        fd(5),
        format!("{start}/{sd}"),
        format!("{end}/{ed}"),
        MAX_PREROLL.to_string(),
        mode.into(),
        clock.raster.0.to_string(),
        clock.raster.1.to_string(),
        export.into(),
        "--held-source-origin".into(),
        format!("{origin}/{od}"),
    ];
    if let Some(index) = clock.enhancement_index {
        args.extend(["--enhancement-track".into(), index.to_string()]);
    }
    args
}

/// The route's actual encode of a composed window: the helper's
/// 10-bit PQ picture on the title's picture grid (as the route's own pipe
/// recipe reads it: `-r` on the input), and the reconstructed 8.1's encoder
/// arguments. Without `-r` the NUT's millisecond timestamps reach the encoder
/// unevenly and it drops and repeats pictures: Delta E 10.7 instead of 3.1 on
/// the same window.
pub(crate) fn encode_args(
    clock: &Clock,
    video_kbps: u32,
    encoder: plurx_core::transcode::Encoder,
    policy: Option<plurx_core::transcode::VaapiHdrPolicy>,
    output: &Path,
) -> Result<Vec<String>, String> {
    let mut args: Vec<String> = ["-hide_banner", "-nostdin", "-v", "error"]
        .map(str::to_owned)
        .into();
    if encoder == plurx_core::transcode::Encoder::Vaapi {
        args.extend(encoder.init_args());
    }
    // `CONSUMER_THREADS`: one decoder thread, one filter thread.
    args.extend(["-filter_threads".to_owned(), "1".to_owned()]);
    args.extend([
        "-r".to_owned(),
        format!("{}/{}", clock.rate.0, clock.rate.1),
    ]);
    args.extend(
        [
            "-threads", "1", "-f", "nut", "-i", "pipe:0", "-map", "0:v:0",
        ]
        .map(str::to_owned),
    );
    let mut filter = "setparams=range=tv:color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc,format=p010le".to_owned();
    if encoder == plurx_core::transcode::Encoder::Vaapi {
        filter.push_str(",hwupload=extra_hw_frames=4");
    }
    args.extend(["-vf".into(), filter]);
    args.extend(
        plurx_core::transcode::reconstructed_p81_window_encode_args(
            encoder,
            policy,
            video_kbps,
            clock.raster.0,
            clock.raster.1,
            clock.rate,
            plurx_core::transcode::VodFrameGrid::new(clock.rate.0, clock.rate.1)
                .ok_or("FEL recipe cadence exceeds the frozen picture grid")?
                .frames_per_segment,
        )
        .ok_or("no reconstructed 8.1 encode for this raster and cadence")?,
    );
    args.extend([
        "-movflags".to_owned(),
        "+frag_keyframe+empty_moov+default_base_moof".to_owned(),
        "-f".to_owned(),
        "mp4".to_owned(),
        "-y".to_owned(),
    ]);
    args.push(output.to_string_lossy().into_owned());
    Ok(args)
}

/// Everything one title's measurement needs; nothing here is request data.
pub(crate) struct Sample<'a> {
    pub(crate) source: &'a std::fs::File,
    pub(crate) clock: Clock,
    pub(crate) duration_ms: i64,
    pub(crate) envelope: plurx_core::transcode::EnhancementRateEnvelope,
    pub(crate) encoder: plurx_core::transcode::Encoder,
    pub(crate) vaapi_hdr_policy: Option<plurx_core::transcode::VaapiHdrPolicy>,
    pub(crate) renderer: &'a Path,
    pub(crate) renderer_env: Vec<(String, std::ffi::OsString)>,
    pub(crate) ffmpeg: String,
    pub(crate) runtime_cache: &'a Path,
    /// Where the renderer was admitted to decode; a window whose helper
    /// decoded in software under a GPU admission is refused (it ran threads
    /// nobody was debited), as in the streaming route.
    pub(crate) decode: RendererDecode,
    /// Foreground work, a job cancel or shutdown: every stage kills and reaps
    /// its children and returns.
    pub(crate) cancel: tokio_util::sync::CancellationToken,
    /// What the measurement is charged (its reconstruction slot and the
    /// job's admission extension). Every stage's child group holds a clone
    /// until its children are reaped, so an abandoned measurement cannot
    /// release the charge while a child may still run. `None` in fixtures
    /// that measure outside a qualification.
    pub(crate) charge: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

impl Sample<'_> {
    /// Charge `group` with this measurement until its children are reaped.
    fn charge_group(&self, group: &mut child_group::Group) {
        if let Some(charge) = &self.charge {
            group.hold_until_reaped(Arc::clone(charge));
        }
    }
}

/// The pooled active-picture deltas of every window, and each window's score.
pub(crate) struct Measurement {
    pub(crate) windows: Vec<WindowScore>,
    pub(crate) served: Vec<f64>,
    pub(crate) dropped: Vec<f64>,
    /// The renderer refused the title's Dolby Vision content on a window
    /// ([`RENDERER_CONTENT_REFUSALS`]): the route could not serve it either,
    /// so measuring stops and the title stores a refusal with this reason.
    /// Or a pairing refusal: a window's layers do not match, and playback would
    /// break there, so the whole title keeps the plain conversion.
    pub(crate) refused: Option<String>,
}

/// Why a sample window has no score.
#[derive(Debug)]
pub(crate) enum WindowError {
    /// The renderer refused this title's content: a fact about the source,
    /// the reconstruction and its recipe, not about this attempt.
    Refused(&'static str),
    /// The window's base and enhancement layers do not match. The renderer
    /// can refuse one start in a title whose whole-title pass paired; playback
    /// starts its windows the same way, so it would break there too.
    Unpaired,
    /// The renderer itself gave up on the window. Usually this attempt's
    /// trouble, but a window that holds a lost base picture ends the same way.
    Renderer(String),
    Failed(String),
}

impl From<String> for WindowError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<&str> for WindowError {
    fn from(error: &str) -> Self {
        Self::Failed(error.to_owned())
    }
}

/// The renderer's refusals of a picture's Dolby Vision content
/// (`require_content` in `tools/dv_processing/fel_renderer.h`), as its last
/// `Probe failed: ` line names them. Any other exit-1 line (allocation,
/// output, GPU) is a failure of the attempt, which is retried. The `CCM 001
/// composition: ` reasons are the parameter checks in `fel_compose.h`; its GPU
/// failures begin the same way, so each reason is matched whole. Every such
/// message must be listed (see `every_renderer_content_refusal_is_listed`).
pub(crate) const RENDERER_CONTENT_REFUSALS: &[&str] = &[
    "bounded fresh decoder-attached RPU bytes",
    "parsed RPU header",
    "fresh P7 FEL profile",
    "synthetic P7 FEL profile",
    "bounded fresh P7 header subset",
    "bounded fresh P7 control header subset",
    "unsupported normalization/explicit filter header",
    "unsupported full-range base metadata",
    "unsupported spatial resampling flags",
    "unsupported mapping partitions",
    "unsupported reconstructed signal representation",
    "LINEAR_DZ mapping and DM metadata",
    "PQ full-range reconstructed control representation",
    "invalid active area metadata",
    "unsupported EOTF parameters",
    "single identity polynomial segment",
    "identity polynomial coefficient control",
    "bounded fractional NLQ parameters",
    "unsupported vdr_in_max range",
    "unsupported bounded vdr_in_max residual clipping",
    "bounded decoder-derived FEL metadata mapping",
    "raw and decoded FEL NLQ metadata agree",
    "raw and decoded FEL color offsets agree",
    "raw and decoded FEL color matrices agree",
    "unsupported source color matrix/offset subset",
    "CCM 001 composition: bit depths outside clause 5.3.2",
    "CCM 001 composition: coefficient_log2_denom outside clause 5.3.2",
    "CCM 001 composition: pivot count",
    "CCM 001 composition: pivots outside the BL code range",
    "CCM 001 composition: decreasing pivots",
    "CCM 001 composition: mapping method or order",
    "CCM 001 composition: coefficient outside clause 5.3.3's range",
    "CCM 001 composition: nlq_offset outside clause 5.3.4",
    "CCM 001 composition: NLQ parameter range",
    "CCM 001 composition: LINEAR_DZ with one partition only",
];
const RPU_PARSER_REFUSAL: &str = "RPU parser rejected input";

/// Whether the renderer, the group's first child, exited with `code`.
fn renderer_exited(status: Option<&std::io::Result<std::process::ExitStatus>>, code: i32) -> bool {
    status.is_some_and(|status| {
        status
            .as_ref()
            .is_ok_and(|status| status.code() == Some(code))
    })
}

/// The content refusal the renderer reported, if it exited 1 and its last
/// refusal line names one exactly.
fn renderer_content_refusal(
    status: Option<&std::io::Result<std::process::ExitStatus>>,
    helper_log: &str,
) -> Option<&'static str> {
    if !renderer_exited(status, 1) {
        return None;
    }
    let line = helper_log
        .lines()
        .rev()
        .find(|line| line.starts_with("Probe failed: ") || line.starts_with(RPU_PARSER_REFUSAL))?;
    if line.starts_with(RPU_PARSER_REFUSAL) {
        return Some(RPU_PARSER_REFUSAL);
    }
    let reason = line["Probe failed: ".len()..].trim();
    RENDERER_CONTENT_REFUSALS
        .iter()
        .copied()
        .find(|known| *known == reason)
}

/// What a window's failed render says, from the renderer's own exit.
fn window_error(
    status: Option<&std::io::Result<std::process::ExitStatus>>,
    helper_log: &str,
    failure: String,
) -> WindowError {
    if let Some(reason) = renderer_content_refusal(status, helper_log) {
        WindowError::Refused(reason)
    } else if renderer_exited(status, DV_HELPER_EXIT_EL_PAIRING) {
        WindowError::Unpaired
    } else if renderer_exited(status, 1) {
        WindowError::Renderer(failure)
    } else {
        WindowError::Failed(failure)
    }
}

/// Measure up to `count` lit windows: each slot's primary position, or its
/// alternate when the primary's reference is dark (a fade, a title card).
/// Fewer than `count` windows come back when both are dark. A window whose
/// content the renderer refuses, or whose layers do not match, ends the
/// measurement with that refusal.
pub(crate) async fn measure(sample: &Sample<'_>, count: usize) -> Result<Measurement, String> {
    measure_with(sample.duration_ms, count, |at_ms| {
        measure_window(sample, at_ms)
    })
    .await
}

/// One window's score and its served and EL-dropped deltas; `None` when dark.
type Window = Option<(WindowScore, Vec<f64>, Vec<f64>)>;

/// [`measure`] over any window renderer.
async fn measure_with<W, F>(
    duration_ms: i64,
    count: usize,
    mut window: W,
) -> Result<Measurement, String>
where
    W: FnMut(i64) -> F,
    F: std::future::Future<Output = Result<Window, WindowError>>,
{
    let mut measurement = Measurement {
        windows: Vec::with_capacity(count),
        served: Vec::new(),
        dropped: Vec::new(),
        refused: None,
    };
    let slots = q::sample_positions(duration_ms, count);
    for positions in &slots {
        for &at_ms in positions {
            match window(at_ms).await {
                Ok(Some((score, served, dropped))) => {
                    measurement.served.extend_from_slice(&served);
                    measurement.dropped.extend_from_slice(&dropped);
                    measurement.windows.push(score);
                    break;
                }
                Ok(None) => {}
                Err(WindowError::Refused(reason)) => {
                    tracing::info!(target: "plurxd::dv", at_ms, reason,
                        "the FEL renderer refused this title's content");
                    measurement.refused = Some(reason.to_owned());
                    return Ok(measurement);
                }
                Err(WindowError::Unpaired) => {
                    measurement.refused = Some(unpaired_at(at_ms));
                    return Ok(measurement);
                }
                Err(WindowError::Renderer(error)) => {
                    // The layers usually stay apart after a lost base picture,
                    // so the next position tells that from a failed attempt.
                    let next = slots.iter().flatten().copied().find(|next| *next > at_ms);
                    if let Some(next) = next {
                        measurement.refused = match window(next).await {
                            Err(WindowError::Unpaired) => Some(unpaired_at(next)),
                            Err(WindowError::Refused(reason)) => Some(reason.to_owned()),
                            _ => None,
                        };
                        if measurement.refused.is_some() {
                            return Ok(measurement);
                        }
                    }
                    return Err(format!("window at {at_ms} ms of {duration_ms}: {error}"));
                }
                Err(WindowError::Failed(error)) => {
                    return Err(format!("window at {at_ms} ms of {duration_ms}: {error}"))
                }
            }
        }
    }
    Ok(measurement)
}

/// The title's stored refusal when its layers do not match at `at_ms`.
fn unpaired_at(at_ms: i64) -> String {
    tracing::info!(target: "plurxd::dv", at_ms, "the title's layers do not match");
    plurx_core::transcode::dv_processing::el_pairing_refusal(&format!(
        "checked at {} s",
        at_ms / 1000
    ))
}

/// One window's score and active-picture deltas; `None` when its reference
/// has no lit picture to measure.
async fn measure_window(sample: &Sample<'_>, at_ms: i64) -> Result<Window, WindowError> {
    let window = sample.clock.window_at(at_ms)?;
    let scratch = tempfile::Builder::new()
        .prefix("dv-fel-qualify-")
        .tempdir_in(sample.runtime_cache)
        .map_err(|e| e.to_string())?;
    let reference = render(
        sample,
        window,
        "fel",
        FEL_RGB48_EXPORT,
        scratch.path(),
        None,
    )
    .await?;
    // The letterbox of the window's brightest picture: a fade-in's first
    // frame says nothing about it.
    let Some(region) = q::brightest(&reference).and_then(q::active_region) else {
        return Ok(None);
    };
    let dropped = render(
        sample,
        window,
        "base-rpu",
        BASE_RGB48_EXPORT,
        scratch.path(),
        None,
    )
    .await?;
    let encoded = scratch.path().join("served.mp4");
    render(
        sample,
        window,
        "fel",
        YUV420P10_EXPORT,
        scratch.path(),
        Some(&encoded),
    )
    .await?;
    let served = decode(sample, &encoded).await?;
    drop(scratch);
    let (mut window_served, mut window_dropped) = (Vec::new(), Vec::new());
    for ((reference, served), dropped) in reference.iter().zip(&served).zip(&dropped) {
        if !q::active_deltas(reference, served, region, &mut window_served)
            || !q::active_deltas(reference, dropped, region, &mut window_dropped)
        {
            return Err("window pictures differ in shape".into());
        }
    }
    let (served, dropped) = (window_served.clone(), window_dropped.clone());
    let samples = window_served.len() as u64;
    let (served_mean, served_p99) = q::mean_p99(&mut window_served).ok_or("no served samples")?;
    let (dropped_mean, dropped_p99) =
        q::mean_p99(&mut window_dropped).ok_or("no EL-dropped samples")?;
    let round = |v: f64| (v * 10_000.0).round() / 10_000.0;
    Ok(Some((
        WindowScore {
            start_ms: window.0 .0 * 1000 / i64::from(window.0 .1),
            served_mean: round(served_mean),
            served_p99: round(served_p99),
            dropped_mean: round(dropped_mean),
            dropped_p99: round(dropped_p99),
            samples,
        },
        served,
        dropped,
    )))
}

fn read_end_file(pipe: std::io::PipeReader) -> std::fs::File {
    std::os::fd::OwnedFd::from(pipe).into()
}

/// Only the renderer's private evidence directory and write-only NUT pipe
/// cross exec. Original media stays behind SourceInput's revocable HTTP URL.
/// This deliberately does not clear or bypass a general descriptor-handoff tag.
fn inherit_renderer_outputs(
    command: &mut tokio::process::Command,
    directory: &std::fs::File,
    output: &std::fs::File,
    stdio: crate::producer_spawn::ChildStdios<'_>,
    profile: ArgumentProfile,
) -> Result<std::sync::Arc<crate::producer_spawn::DescriptorManifest>, String> {
    use std::os::unix::fs::FileTypeExt;
    if !directory
        .metadata()
        .map_err(|error| error.to_string())?
        .is_dir()
        || !output
            .metadata()
            .map_err(|error| error.to_string())?
            .file_type()
            .is_fifo()
    {
        return Err("FEL renderer handoff requires an output directory and pipe".into());
    }
    // SAFETY: F_GETFL only inspects the already-owned pipe descriptor.
    let flags = unsafe { libc::fcntl(output.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 || flags & libc::O_ACCMODE != libc::O_WRONLY {
        return Err("FEL renderer pipe must be write-only".into());
    }
    crate::producer_spawn::Descriptors::from_mappings(
        &[(directory.as_raw_fd(), 4), (output.as_raw_fd(), 5)],
        None,
    )
    .prepare_with_profile(command, stdio, profile)
    .map_err(|error| error.to_string())
}

/// Retain child registrations and the input bridge until every child has been
/// positively reaped and every physical read joined, including setup errors.
struct QualificationStage {
    children: Vec<(tokio::process::Child, crate::process_control::ChildJob)>,
    group: Option<child_group::Group>,
    group_close: Option<tokio::task::JoinHandle<Vec<std::io::Result<std::process::ExitStatus>>>>,
    group_join_unconfirmed: bool,
    input: Option<crate::source_input::SourceInput>,
    input_close: Option<tokio::task::JoinHandle<std::io::Result<()>>>,
    input_close_unconfirmed: bool,
    // Registry guards pin generated files/directories through physical cleanup.
    assets: Vec<plurx_core::process::source_lifetime::DaemonFileRegistration>,
}
impl QualificationStage {
    fn new(input: Option<crate::source_input::SourceInput>) -> Self {
        Self {
            children: Vec::new(),
            group: None,
            group_close: None,
            group_join_unconfirmed: false,
            input,
            input_close: None,
            input_close_unconfirmed: false,
            assets: Vec::new(),
        }
    }

    async fn close_group_and_wait(&mut self) -> Vec<std::io::Result<std::process::ExitStatus>> {
        if let Some(group) = self.group.take() {
            // A cancelled await leaves its owned join in the stage. Drop joins
            // the physical group before it can close the source bridge.
            self.group_close = Some(tokio::spawn(group.close()));
        }
        let closed = match self.group_close.as_mut() {
            Some(close) => Some(close.await),
            None => None,
        };
        self.group_close.take();
        match closed {
            Some(Ok(statuses)) => statuses,
            Some(Err(error)) => {
                self.group_join_unconfirmed = true;
                tracing::error!(%error, "FEL group join failed; retaining source owner");
                std::future::pending().await
            }
            None => Vec::new(),
        }
    }

    async fn close_and_wait(&mut self) {
        self.close_group_and_wait().await;
        for (child, _) in &mut self.children {
            let _ = child.start_kill();
        }
        for (child, _) in &mut self.children {
            reap(child).await;
        }
        self.children.clear();
        if let Some(input) = self.input.take() {
            // The owned task survives cancellation of this await. Stage Drop
            // retains its join handle instead of dropping the close future.
            self.input_close = Some(tokio::spawn(input.close_and_wait()));
        }
        let closed = match self.input_close.as_mut() {
            Some(close) => Some(close.await),
            None => None,
        };
        self.input_close.take();
        if let Some(closed) = closed {
            if !matches!(closed, Ok(Ok(()))) {
                self.input_close_unconfirmed = true;
                tracing::error!(
                    ?closed,
                    "FEL source bridge could not confirm physical close; retaining owner"
                );
                std::future::pending::<()>().await;
            }
        }
        self.assets.clear();
    }
}
impl Drop for QualificationStage {
    fn drop(&mut self) {
        for (child, _) in &mut self.children {
            let _ = child.start_kill();
        }
        let mut children = std::mem::take(&mut self.children);
        let group = self.group.take();
        let group_close = self.group_close.take();
        let closure_unconfirmed = self.group_join_unconfirmed || self.input_close_unconfirmed;
        let input = self.input.take();
        let input_close = self.input_close.take();
        let assets = std::mem::take(&mut self.assets);
        if !closure_unconfirmed
            && children.is_empty()
            && group.is_none()
            && group_close.is_none()
            && input.is_none()
            && input_close.is_none()
        {
            return;
        }
        // An abandoned future transfers its owned children and broker, never
        // a settled receipt. Job registrations survive through the real joins.
        tokio::spawn(async move {
            if closure_unconfirmed {
                std::future::pending::<()>().await;
            }
            if let Some(close) = group_close {
                if let Err(error) = close.await {
                    tracing::error!(%error, "abandoned FEL group join remains unconfirmed");
                    std::future::pending::<()>().await;
                }
            }
            if let Some(group) = group {
                group.close().await;
            }
            for (child, _) in &mut children {
                reap(child).await;
            }
            drop(children);
            let closed = match input_close {
                Some(close) => close
                    .await
                    .map_err(std::io::Error::other)
                    .and_then(|closed| closed),
                None => match input {
                    Some(input) => input.close_and_wait().await,
                    None => Ok(()),
                },
            };
            if let Err(error) = closed {
                tracing::error!(%error, "abandoned FEL source bridge close remains unconfirmed");
                std::future::pending::<()>().await;
            }
            drop(assets);
        });
    }
}

/// Render one window. With `encode_to`, the picture goes through the route's
/// encode into that file and nothing is returned; otherwise its R'G'B'
/// lattices come back. A qualification must have an existing admitted reader.
async fn render(
    sample: &Sample<'_>,
    window: (Instant, Instant),
    mode: &str,
    export: &str,
    scratch: &Path,
    encode_to: Option<&Path>,
) -> Result<Vec<Lattice>, WindowError> {
    let input = crate::source_input::SourceInput::open_current_held(
        sample.source,
        "FEL qualification renderer",
    )
    .await?
    .ok_or("FEL qualification requires an admitted source input")?;
    let mut stage = QualificationStage::new(Some(input));
    let result = render_owned(sample, window, mode, export, scratch, encode_to, &mut stage).await;
    stage.close_and_wait().await;
    result
}

async fn render_owned(
    sample: &Sample<'_>,
    window: (Instant, Instant),
    mode: &str,
    export: &str,
    scratch: &Path,
    encode_to: Option<&Path>,
    stage: &mut QualificationStage,
) -> Result<Vec<Lattice>, WindowError> {
    let evidence = scratch.join(format!("render-{mode}-{export}"));
    std::fs::create_dir(&evidence).map_err(|error| error.to_string())?;
    let directory = plurx_core::fs_secure::open_directory_nofollow_blocking(&evidence)
        .map_err(|error| error.to_string())?;
    // This directory was created immediately above for this qualification;
    // an arbitrary media or subtitle handle must never gain this registration.
    stage.assets.push(
        plurx_core::process::source_lifetime::register_daemon_file(&directory, &evidence)
            .map_err(|error| error.to_string())?,
    );
    let (read, write) = std::io::pipe().map_err(|error| error.to_string())?;
    let write: std::fs::File = std::os::fd::OwnedFd::from(write).into();
    let diagnostics_path = scratch.join(format!("{mode}-{export}.log"));
    let diagnostics =
        std::fs::File::create(&diagnostics_path).map_err(|error| error.to_string())?;
    stage.assets.push(
        plurx_core::process::source_lifetime::register_daemon_file(&diagnostics, &diagnostics_path)
            .map_err(|error| error.to_string())?,
    );
    let mut args = helper_args(&sample.clock, window, mode, export);
    args[0] = stage
        .input
        .as_ref()
        .expect("owned source input")
        .url()
        .into();
    let mut helper = tokio::process::Command::new(sample.renderer);
    helper
        .current_dir(scratch)
        .args(args)
        .envs(
            sample
                .renderer_env
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_os_str())),
        )
        .env("MESA_SHADER_CACHE_DIR", scratch)
        .env("MESA_SHADER_CACHE_MAX_SIZE", "64M")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    let helper_manifest = inherit_renderer_outputs(
        &mut helper,
        &directory,
        &write,
        crate::producer_spawn::ChildStdios {
            stdin: crate::producer_spawn::ChildStdio::Null,
            stdout: crate::producer_spawn::ChildStdio::Piped,
            stderr: crate::producer_spawn::ChildStdio::File(&diagnostics),
        },
        ArgumentProfile::FelRendererWindowV1,
    )?;
    let mut device = None;
    let mut consumer = tokio::process::Command::new(&sample.ffmpeg);
    match encode_to {
        Some(output) => {
            let mut args = encode_args(
                &sample.clock,
                sample.envelope.target_kbps(),
                sample.encoder,
                sample.vaapi_hdr_policy,
                output,
            )?;
            sample.envelope.apply_args(&mut args, sample.encoder);
            if sample.encoder == plurx_core::transcode::Encoder::Vaapi {
                let option = args
                    .iter()
                    .position(|arg| arg == "-vaapi_device")
                    .ok_or("FEL VAAPI encode has no device operand")?;
                let operand = args
                    .get_mut(option + 1)
                    .ok_or("FEL VAAPI device operand is missing")?;
                let path = std::fs::canonicalize(&*operand).map_err(|error| error.to_string())?;
                let held = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(path)
                    .map_err(|error| error.to_string())?;
                // The typed manifest validates this held device's DRM character
                // identity. FFmpeg receives that exact object, never a pathname
                // it could reopen after validation or an ambient /dev exception.
                *operand = "/proc/self/fd/7".into();
                device = Some(held);
            }
            consumer.args(args);
            consumer.stdout(Stdio::null());
        }
        None => {
            consumer.args(rgb48_args("pipe:0", true));
            consumer.stdout(Stdio::piped());
        }
    }
    consumer.current_dir(scratch).kill_on_drop(true);
    let read = read_end_file(read);
    let descriptors = match device.as_ref() {
        Some(device) => {
            crate::producer_spawn::Descriptors::from_mappings(&[(device.as_raw_fd(), 7)], None)
        }
        None => crate::producer_spawn::Descriptors::default(),
    };
    let consumer_manifest = descriptors
        .prepare_with_profile(
            &mut consumer,
            crate::producer_spawn::ChildStdios {
                stdin: crate::producer_spawn::ChildStdio::File(&read),
                stdout: if encode_to.is_some() {
                    crate::producer_spawn::ChildStdio::Null
                } else {
                    crate::producer_spawn::ChildStdio::Piped
                },
                stderr: crate::producer_spawn::ChildStdio::Piped,
            },
            ArgumentProfile::Ffmpeg {
                drm_device: device.as_ref().map(|_| 7),
            },
        )
        .map_err(|error| error.to_string())?;
    let work = if encode_to.is_some() {
        "Dolby Vision FEL qualification encode"
    } else {
        "Dolby Vision FEL qualification sample"
    };
    let mut group =
        plurx_core::process::source_lifetime::mediated(child_group::Group::start_with_manifest(
            &mut helper,
            &sample.cancel,
            ChildWork::background("Dolby Vision FEL qualification render"),
            helper_manifest,
        ))
        .await?;
    sample.charge_group(&mut group);
    stage.group = Some(group);
    // The command's prepared hook pins the output writer until it is dropped.
    drop(helper);
    drop(write);
    // Only the output NUT pipe crosses this mediated spawn boundary.
    plurx_core::process::source_lifetime::mediated(async {
        stage
            .group
            .as_mut()
            .expect("owned renderer group")
            .add_with_manifest(
                &mut consumer,
                ChildWork::background(work),
                &consumer_manifest,
            )
    })
    .await?;
    drop((consumer, consumer_manifest, read));
    let group = stage.group.as_mut().expect("owned qualification group");
    let (guard, id, children) = group.parts();
    let (helper, consumer) = children.split_at_mut(1);
    let (helper, consumer) = (&mut helper[0], &mut consumer[0]);
    let outcome = child_group::supervise(guard, id, &sample.cancel, async {
        let trace = helper.stdout.take().ok_or("the renderer has no trace")?;
        let stdout = consumer.stdout.take();
        let stderr = consumer.stderr.take();
        let consume = async {
            match stdout {
                Some(stdout) => lattices(stdout, sample.clock.raster).await,
                None => Ok(Vec::new()),
            }
        };
        let (lattices, trace, diagnostic) =
            tokio::join!(consume, read_trace(trace), read_diagnostic(stderr));
        let diagnostic = diagnostic?;
        // A short read is reported with the children's exits and logs once
        // the group is closed, not on its own: alone it hides why the
        // picture stopped.
        let lattices = match lattices {
            Ok(lattices) => lattices,
            Err(short) => return Ok((Err(short), diagnostic)),
        };
        child_group::wait_dead(id).await;
        if let Some(output) = encode_to {
            let bytes = std::fs::read(output).map_err(|e| e.to_string())?;
            plurx_core::transcode::validate_encoded_enhancement_envelope(&bytes, sample.envelope)
                .map_err(str::to_owned)?;
        }
        if sample.decode == RendererDecode::Gpu && decoded_in_software(&trace?)? {
            return Err(
                "the renderer decoded in software, but the qualification was admitted for \
                 GPU decode and holds no CPU for software decoders"
                    .into(),
            );
        }
        Ok((Ok(lattices), diagnostic))
    })
    .await;
    let statuses = stage.close_group_and_wait().await;
    let (lattices, diagnostic) = outcome?;
    let failed = statuses
        .iter()
        .any(|status| !status.as_ref().is_ok_and(|status| status.success()));
    if failed || lattices.is_err() {
        let helper_log = std::fs::read_to_string(scratch.join(format!("{mode}-{export}.log")))
            .unwrap_or_default();
        // The helper is the group's first child (`ChildGroup::start` holds
        // it, the consumer is added after it, and `close` reaps in order).
        let failure = stage_failure(
            &format!("FEL qualification render {mode} {export}"),
            lattices.as_ref().err().map(String::as_str),
            &statuses,
            &helper_log,
            &diagnostic,
        );
        return Err(window_error(statuses.first(), &helper_log, failure));
    }
    Ok(lattices?)
}

/// One error for a qualification stage that stopped short or exited badly:
/// the short read, every child's exit, the helper log's tail and the
/// consumer's stderr, so the cause is in the log line that reports it.
fn stage_failure(
    stage: &str,
    short: Option<&str>,
    statuses: &[std::io::Result<std::process::ExitStatus>],
    helper_log: &str,
    diagnostic: &str,
) -> String {
    let tail = helper_log
        .char_indices()
        .rev()
        .nth(400)
        .map_or(helper_log, |(at, _)| &helper_log[at..]);
    let exits = statuses
        .iter()
        .map(|status| match status {
            Ok(status) => status.to_string(),
            Err(error) => error.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{stage} failed: {}; exits [{exits}]; helper: {}; consumer: {}",
        short.unwrap_or("a child exited unsuccessfully"),
        tail.trim(),
        diagnostic
    )
}

async fn read_diagnostic(stderr: Option<tokio::process::ChildStderr>) -> Result<String, String> {
    let Some(mut stderr) = stderr else {
        return Ok(String::new());
    };
    let mut diagnostic = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let read = stderr.read(&mut buffer).await.map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        let retained = read.min(4096usize.saturating_sub(diagnostic.len()));
        diagnostic.extend_from_slice(&buffer[..retained]);
    }
    Ok(String::from_utf8_lossy(&diagnostic).trim().to_owned())
}

async fn read_trace(stdout: tokio::process::ChildStdout) -> Result<String, String> {
    let mut bytes = Vec::new();
    stdout
        .take(TRACE_LIMIT)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether the helper's decoder report says it opened its decoders without a
/// VA-API device (four software frame workers per layer).
fn decoded_in_software(trace: &str) -> Result<bool, String> {
    let report = trace
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|row| row.get("kind").and_then(serde_json::Value::as_str) == Some("decoder"))
        .ok_or("the renderer reported no decoder")?;
    Ok(crate::vodencode::dv_runtime::helper_decoder(&report)?.1)
}

/// Run one stage under the stage deadline and the qualification's cancel.
async fn supervised<T>(
    cancel: &tokio_util::sync::CancellationToken,
    work: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::select! {
        result = tokio::time::timeout(STAGE_DEADLINE, work) => {
            result.map_err(|_| "a FEL qualification stage exceeded its deadline".to_owned())?
        }
        () = cancel.cancelled() => Err("FEL qualification was preempted or cancelled".into()),
    }
}

/// Kill and reap a stage child that did not finish on its own.
async fn reap(child: &mut tokio::process::Child) {
    let _ = child.start_kill();
    loop {
        match child.wait().await {
            Ok(_) => return,
            Err(error) => {
                tracing::warn!(%error, "FEL child join failed; retaining its owner");
                let _ = child.start_kill();
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn decode(sample: &Sample<'_>, encoded: &Path) -> Result<Vec<Lattice>, String> {
    let input = plurx_core::fs_secure::open_read_nofollow_blocking(encoded)
        .map_err(|error| error.to_string())?;
    if !input
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("FEL served window must be a generated regular file".into());
    }
    let mut stage = QualificationStage::new(None);
    stage.assets.push(
        plurx_core::process::source_lifetime::register_daemon_file(&input, encoded)
            .map_err(|error| error.to_string())?,
    );
    let mut command = tokio::process::Command::new(&sample.ffmpeg);
    command
        .current_dir(
            encoded
                .parent()
                .ok_or("FEL served window has no owned directory")?,
        )
        .args(rgb48_args("/proc/self/fd/6", false))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let manifest =
        crate::producer_spawn::Descriptors::from_mappings(&[(input.as_raw_fd(), 6)], None)
            .prepare_with_profile(
                &mut command,
                crate::producer_spawn::ChildStdios {
                    stdin: crate::producer_spawn::ChildStdio::Null,
                    stdout: crate::producer_spawn::ChildStdio::Piped,
                    stderr: crate::producer_spawn::ChildStdio::Piped,
                },
                ArgumentProfile::Ffmpeg { drm_device: None },
            )
            .map_err(|error| error.to_string())?;
    let mut group =
        plurx_core::process::source_lifetime::mediated(child_group::Group::start_with_manifest(
            &mut command,
            &sample.cancel,
            ChildWork::background("Dolby Vision FEL qualification sample"),
            manifest,
        ))
        .await?;
    sample.charge_group(&mut group);
    stage.group = Some(group);
    let group = stage.group.as_mut().expect("owned decoder group");
    let (guard, id, children) = group.parts();
    let child = &mut children[0];
    let outcome = child_group::supervise(guard, id, &sample.cancel, async {
        let stdout = child.stdout.take().ok_or("decoder has no output")?;
        let (lattices, diagnostic) = tokio::join!(
            lattices(stdout, sample.clock.raster),
            read_diagnostic(child.stderr.take())
        );
        let diagnostic = diagnostic?;
        if lattices.is_ok() {
            child_group::wait_dead(id).await;
        }
        Ok((lattices, diagnostic))
    })
    .await;
    let statuses = stage.close_group_and_wait().await;
    stage.close_and_wait().await;
    let (lattices, diagnostic) = outcome?;
    let failed = statuses
        .iter()
        .any(|status| !status.as_ref().is_ok_and(|status| status.success()));
    if failed || lattices.is_err() {
        return Err(stage_failure(
            "FEL served window decode",
            lattices.as_ref().err().map(String::as_str),
            &statuses,
            "",
            &diagnostic,
        ));
    }
    lattices
}

/// Raw 16-bit R'G'B' pictures of the input. The helper's own R'G'B' export is
/// already full-range rgb48; the encoded window is limited-range BT.2020
/// YCbCr and is expanded with the same matrix as the measurement tools.
fn rgb48_args(input: &str, nut: bool) -> Vec<String> {
    let mut args: Vec<String> = ["-hide_banner", "-nostdin", "-v", "error"]
        .map(str::to_owned)
        .into();
    // `CONSUMER_THREADS`: one decoder thread, one filter thread.
    args.extend(["-filter_threads".to_owned(), "1".to_owned()]);
    args.extend(["-threads".to_owned(), "1".to_owned()]);
    if nut {
        args.extend(["-f".to_owned(), "nut".to_owned()]);
    }
    let filter = if nut {
        "format=rgb48le"
    } else {
        q::RGB48_FROM_PQ_YUV_FILTER.trim()
    };
    args.extend(
        [
            "-i",
            input,
            "-map",
            "0:v:0",
            "-frames:v",
            &q::WINDOW_FRAMES.to_string(),
            "-fps_mode",
            "passthrough",
            "-vf",
            filter,
            "-f",
            "rawvideo",
            "pipe:1",
        ]
        .map(str::to_owned),
    );
    args
}

async fn lattices(
    mut stdout: impl tokio::io::AsyncRead + Unpin,
    raster: (u32, u32),
) -> Result<Vec<Lattice>, String> {
    let (width, height) = (raster.0 as usize, raster.1 as usize);
    let mut frame = vec![0_u8; width * height * 6];
    let mut out = Vec::with_capacity(q::WINDOW_FRAMES as usize);
    for received in 0..q::WINDOW_FRAMES {
        stdout.read_exact(&mut frame).await.map_err(|error| {
            format!(
                "the window ended early after {received} of {} {width}x{height} pictures ({error})",
                q::WINDOW_FRAMES
            )
        })?;
        out.push(Lattice::from_rgb48(&frame, width, height).ok_or("invalid window picture")?);
    }
    Ok(out)
}

/// Why a node did not admit the FEL qualification's graph.
#[derive(Debug)]
pub(crate) enum AdmissionRefusal {
    /// Something holds what it needs for now.
    Busy(String),
    /// This node's settings never leave room for it.
    OverBudget(String),
}

/// What the title job did about the FEL qualification.
#[derive(Debug)]
pub(crate) enum Qualification {
    /// Not a Profile 7 FEL title this node measures, the request was answered
    /// or is no longer wanted, or its verdict is current.
    NotDue,
    /// FEL re-encoding is off, or the title's scan found no full layer: no
    /// measurement is made, and a request already on the title stays pending
    /// (the setting may return; the stale-FEL pass retires a minimal layer's).
    NotMeasurable,
    /// The node's reconstruction slot or the GPU is busy; the verdict stays
    /// missing and the next play asks again.
    Busy,
    /// The node's processor or GPU allowance is smaller than the measurement
    /// needs, so not even an idle node could make it.
    OverBudget,
    Stored(q::FelVerdict),
}

/// Canonical native-size production recipe. The playback-request path
/// still uses its explicit recipe, including any lower output raster.
pub(crate) fn default_native_request(
    file: &plurx_core::domain::MediaFile,
    document: &serde_json::Value,
    clock: Clock,
    backend_identity: String,
) -> Result<q::FelRecipeRequest, String> {
    let held_rate =
        plurx_core::transcode::enhancement_stream_rate(document, u32::from(clock.video_index));
    let (target, provenance) =
        plurx_core::transcode::enhancement_source_budget(file, held_rate).map_err(str::to_owned)?;
    let envelope = plurx_core::transcode::EnhancementRateEnvelope::resolve(
        target,
        provenance,
        clock.native_raster.0,
        clock.native_raster.1,
        clock.rate,
        true,
        // The same source-level preference playback planning applies, so the
        // canonical recipe matches what a viewer of this title would request.
        plurx_core::transcode::EnhancementRateLimits {
            preferred_hevc_level: plurx_core::transcode::source_hevc_level_idc(
                document,
                u32::from(clock.video_index),
            )
            .and_then(plurx_core::transcode::EnhancementRateEnvelope::hevc_level_name),
            ..Default::default()
        },
    )
    .map_err(str::to_owned)?;
    Ok(q::FelRecipeRequest::new(
        backend_identity,
        file.size,
        file.mtime,
        envelope,
        q::FelRecipeOutput::new(
            u32::from(clock.video_index),
            clock.native_raster,
            clock.rate,
        ),
    ))
}

/// The deployed renderer a qualification runs, and whether it is still the
/// one it started with (`None` skips that check, for fixtures).
pub(crate) struct Renderer<'a> {
    pub(crate) scanner: String,
    pub(crate) path: &'a Path,
    pub(crate) tools: Option<&'a crate::vodencode::dv_runtime::ToolSet>,
    pub(crate) env: Vec<(String, std::ffi::OsString)>,
    /// Where this node's renderer decodes (`RendererDecode::from_capabilities`).
    pub(crate) decode: RendererDecode,
}

/// The measurement a qualification runs over its sample: [`measure_title`] in
/// production.
pub(crate) type Measurer = for<'a> fn(
    &'a Sample<'a>,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<Measurement, String>> + Send + 'a>,
>;

pub(crate) fn measure_title<'a>(
    sample: &'a Sample<'a>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Measurement, String>> + Send + 'a>> {
    Box::pin(measure(sample, q::WINDOWS))
}

#[derive(Clone, Copy)]
pub(super) enum MaintenanceRecipe<'a> {
    PendingOrNative,
    Native(Option<&'a str>),
}

/// Services borrowed from the admitted title attempt for a single measurement.
pub(super) struct QualificationDeps<'a> {
    pub(super) store: &'a dyn plurx_core::store::Store,
    pub(super) transcode: &'a crate::transcode::TranscodeManager,
    pub(super) runtime_cache: &'a Path,
}

/// Measure and store the title's verdict when it is due on this node.
#[cfg(test)]
pub(super) async fn qualify_if_due(
    deps: QualificationDeps<'_>,
    file: &plurx_core::domain::MediaFile,
    document: &str,
    tools: &crate::vodencode::dv_runtime::ToolSet,
    admission: &Arc<crate::fragment_admission::FragmentAdmission>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Qualification, String> {
    qualify_maintenance_if_due(
        deps,
        file,
        document,
        tools,
        admission,
        cancel,
        MaintenanceRecipe::PendingOrNative,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn qualify_maintenance_if_due(
    deps: QualificationDeps<'_>,
    file: &plurx_core::domain::MediaFile,
    document: &str,
    tools: &crate::vodencode::dv_runtime::ToolSet,
    admission: &Arc<crate::fragment_admission::FragmentAdmission>,
    cancel: &tokio_util::sync::CancellationToken,
    maintenance: MaintenanceRecipe<'_>,
    progress: Option<&dyn crate::analysis_progress::AnalysisProgressSink>,
) -> Result<Qualification, String> {
    qualify_due(
        deps,
        file,
        document,
        tools,
        admission,
        cancel,
        (None, maintenance),
        progress,
    )
    .await
}

/// A live successor may only measure an explicit, still-pending recipe.
/// It must not create opportunistic maintenance work after a competing receipt.
#[allow(clippy::too_many_arguments)]
pub(super) async fn qualify_requested_if_due(
    deps: QualificationDeps<'_>,
    file: &plurx_core::domain::MediaFile,
    document: &str,
    tools: &crate::vodencode::dv_runtime::ToolSet,
    admission: &Arc<crate::fragment_admission::FragmentAdmission>,
    cancel: &tokio_util::sync::CancellationToken,
    recipe_identity: &str,
    progress: Option<&dyn crate::analysis_progress::AnalysisProgressSink>,
) -> Result<Qualification, String> {
    qualify_due(
        deps,
        file,
        document,
        tools,
        admission,
        cancel,
        (Some(recipe_identity), MaintenanceRecipe::PendingOrNative),
        progress,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn qualify_due(
    deps: QualificationDeps<'_>,
    file: &plurx_core::domain::MediaFile,
    document: &str,
    tools: &crate::vodencode::dv_runtime::ToolSet,
    admission: &Arc<crate::fragment_admission::FragmentAdmission>,
    cancel: &tokio_util::sync::CancellationToken,
    (requested_recipe, maintenance): (Option<&str>, MaintenanceRecipe<'_>),
    progress: Option<&dyn crate::analysis_progress::AnalysisProgressSink>,
) -> Result<Qualification, String> {
    let live_recipes = if let Some(recipe) = requested_recipe {
        deps.store
            .dv_title_playback_demands(0, super::now_ms(), Some(file.id))
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .filter(|demand| {
                demand.scanner_digest.as_deref() == Some(tools.title_scanner_digest().as_str())
            })
            .flat_map(|demand| demand.playback_recipes)
            .filter(|identity| identity == recipe)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    if requested_recipe.is_some() && live_recipes.is_empty() {
        return Ok(Qualification::NotDue);
    }
    let renderer = Renderer {
        scanner: tools.fel_reconstruction_identity(),
        path: &tools.renderer,
        tools: Some(tools),
        env: tools.renderer_env.clone(),
        decode: crate::dv_segment::RendererDecode::from_capabilities(
            Path::new(&plurx_core::transcode::vaapi_device()).exists(),
            crate::ffmpeg::has_hevc_main10_vaapi_decode().await,
        ),
    };
    qualify_with_mode(
        deps,
        file,
        document,
        &renderer,
        admission,
        cancel,
        measure_title,
        (
            requested_recipe.map(|_| live_recipes.as_slice()),
            maintenance,
        ),
        progress,
    )
    .await
}

/// What one measurement is charged: the title job's admission extension
/// and the node's reconstruction slot. Shared by every stage's child group
/// and released when the last of them is reaped (extension first, then the
/// slot, as the fields drop).
struct Charge {
    _extension: crate::fragment_admission::ExtensionGuard,
    _slot: crate::transcode::QualificationSlot,
}

/// [`qualify_if_due`] with its renderer and measurement given.
#[cfg(test)]
async fn qualify_with(
    deps: QualificationDeps<'_>,
    file: &plurx_core::domain::MediaFile,
    document: &str,
    renderer: &Renderer<'_>,
    admission: &Arc<crate::fragment_admission::FragmentAdmission>,
    cancel: &tokio_util::sync::CancellationToken,
    measurer: Measurer,
) -> Result<Qualification, String> {
    qualify_with_mode(
        deps,
        file,
        document,
        renderer,
        admission,
        cancel,
        measurer,
        (None, MaintenanceRecipe::PendingOrNative),
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn qualify_with_mode(
    deps: QualificationDeps<'_>,
    file: &plurx_core::domain::MediaFile,
    document: &str,
    renderer: &Renderer<'_>,
    admission: &Arc<crate::fragment_admission::FragmentAdmission>,
    cancel: &tokio_util::sync::CancellationToken,
    measurer: Measurer,
    (requested_recipes, maintenance): (Option<&[String]>, MaintenanceRecipe<'_>),
    progress: Option<&dyn crate::analysis_progress::AnalysisProgressSink>,
) -> Result<Qualification, String> {
    let dv = file.dolby_vision;
    if dv.profile != Some(7)
        || dv.el_present != Some(true)
        || !deps.transcode.fel_qualification_capable()
    {
        return Ok(Qualification::NotDue);
    }
    let settings = deps
        .store
        .get_settings(&[plurx_core::store::keys::DV_FEL_REENCODE])
        .await
        .map_err(|e| e.to_string())?;
    let on =
        |key: &str| plurx_core::store::stored_switch(settings.get(key).map(String::as_str), false);
    // FEL re-encode targets a Dolby Vision display. HDR10 processing is an
    // independent preference and must not leave its qualification pending.
    if !on(plurx_core::store::keys::DV_FEL_REENCODE) {
        return Ok(Qualification::NotMeasurable);
    }
    let encoder = match deps.transcode.fel_qualification_encoder().await {
        Ok(encoder) => encoder,
        Err(reason) => {
            tracing::info!(target:"plurxd::dv",file_id=file.id,%reason,"FEL qualification has no supported encoder");
            return Ok(Qualification::NotDue);
        }
    };
    let backend_identity = match deps
        .transcode
        .fel_identity_for_encoder(&renderer.scanner, encoder)
        .await
    {
        Ok(identity) => identity,
        Err(reason) => {
            tracing::info!(target:"plurxd::dv",file_id=file.id,%reason,"FEL qualification has no encoder identity");
            return Ok(Qualification::NotDue);
        }
    };
    let encoder_class = deps
        .transcode
        .fel_encoder_class(encoder)
        .await
        .map_err(|reason| format!("FEL qualification has no encoder class: {reason}"))?;
    // Read the latest durable request set, not only the title job's enqueue snapshot.
    let current_document = deps
        .store
        .get_file_probe_json(file.id)
        .await
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| document.to_owned());
    // A minimal (or undeclared) layer has nothing to reconstruct: the
    // renderer refuses its RPUs, so measuring it can only fail, every time.
    if plurx_core::scan::dv_title::title_scan_rules_out_fel(&current_document) {
        return Ok(Qualification::NotMeasurable);
    }
    let pending = q::pending_recipes(&current_document, file.size, file.mtime);
    let document: serde_json::Value = serde_json::from_str(document).map_err(|e| e.to_string())?;
    let mut clock = Clock::from_document(&document)?;
    let pending_here = pending.iter().find(|request| {
        request.backend_identity == backend_identity
            && requested_recipes.is_none_or(|recipes| recipes.contains(&request.identity))
    });
    let request = if let MaintenanceRecipe::Native(expected) = maintenance {
        let native = default_native_request(file, &document, clock, backend_identity)?;
        if expected.is_some_and(|identity| identity != native.identity) {
            return Err("the scheduled native FEL recipe changed".into());
        }
        match q::verdict_for(Some(&current_document), &native) {
            q::VerdictState::Missing => native,
            q::VerdictState::Current(_) => pending_here.cloned().unwrap_or(native),
        }
    } else if let Some(request) = pending_here {
        request.clone()
    } else if requested_recipes.is_some() {
        return Ok(Qualification::NotDue);
    } else {
        default_native_request(file, &document, clock, backend_identity)?
    };
    if request.output.video_stream != u32::from(clock.video_index)
        || request.output.rate
            != q::FelRecipeOutput::new(u32::from(clock.video_index), clock.raster, clock.rate).rate
    {
        return Err("FEL recipe source stream or picture clock changed".into());
    }
    clock.raster = (request.output.width, request.output.height);
    request
        .envelope
        .validate_picture(clock.raster.0, clock.raster.1, clock.rate)
        .map_err(str::to_owned)?;
    let identity = request.identity.clone();
    if let q::VerdictState::Current(verdict) = q::verdict_for(Some(&current_document), &request) {
        // A late/idempotent request is satisfied by the receipt that answers
        // it (its own, or a measurement on the right side of its rate);
        // consume only that request without re-running a renderer.
        if pending.iter().any(|r| r.identity == identity) {
            deps.store
                .put_dv_fel_verdict(
                    file.id,
                    file.size,
                    file.mtime,
                    &serde_json::to_value(q::FelRecipeVerdict {
                        request,
                        verdict,
                        encoder: Some(encoder_class),
                    })
                    .map_err(|e| e.to_string())?,
                )
                .await
                .map_err(|e| e.to_string())?;
        }
        return Ok(Qualification::NotDue);
    }
    if !pending.iter().any(|r| r.identity == request.identity)
        && !deps
            .store
            .request_dv_fel_variant(file.id, &request)
            .await
            .map_err(|e| e.to_string())?
    {
        return Err("FEL recipe request could not retain its source-bound pending work".into());
    }
    // The slot is preemptible by a live reconstructed 8.1 (it cancels
    // `cancel`); the GPU graph is a claim on this job's own admission, so the
    // job's idle check does not read its own step as foreground pressure.
    let (slot, decode) = match deps
        .transcode
        .admit_fel_qualification(admission, cancel.clone(), renderer.decode)
        .await
    {
        Ok(admitted) => admitted,
        Err(refusal) => {
            let (reason, outcome) = match refusal {
                AdmissionRefusal::Busy(reason) => (reason, Qualification::Busy),
                AdmissionRefusal::OverBudget(reason) => (reason, Qualification::OverBudget),
            };
            tracing::debug!(target: "plurxd::dv", file_id = file.id, %reason,
                "FEL qualification deferred");
            return Ok(outcome);
        }
    };
    // Owned at once, with nothing fallible between the admit and the guard.
    let charge = Arc::new(Charge {
        _extension: admission.extension_guard(),
        _slot: slot,
    });
    // A render slot is held: the measurement starts here, not at the due
    // checks above, which settle most titles without rendering anything.
    crate::analysis_progress::report_stage(
        progress,
        crate::analysis_progress::dv_title_stage::RENDER_AND_COMPARE,
    );
    let source = crate::fragment_index_cluster::open_source_playback_fence(file, None).await?;
    let mut environment = renderer.env.clone();
    if decode == RendererDecode::Gpu {
        crate::vodencode::dv_runtime::gpu_decode_environment(
            &mut environment,
            &plurx_core::transcode::vaapi_device(),
            &crate::ffmpeg::ffmpeg_bin(),
        );
    }
    #[cfg(not(test))]
    if crate::background_jobs::source_budget().is_none() {
        return Err("FEL qualification requires its owned background source budget".into());
    }
    let sample = Sample {
        source: &source.handle,
        clock,
        duration_ms: file.duration_ms.ok_or("title duration is unknown")?,
        envelope: request.envelope,
        encoder,
        vaapi_hdr_policy: (encoder == plurx_core::transcode::Encoder::Vaapi)
            .then_some(deps.transcode.fel_qualification_vaapi_policy())
            .flatten(),
        renderer: renderer.path,
        renderer_env: environment,
        ffmpeg: crate::ffmpeg::ffmpeg_bin(),
        runtime_cache: deps.runtime_cache,
        decode,
        cancel: cancel.clone(),
        charge: Some(Arc::clone(&charge) as Arc<dyn std::any::Any + Send + Sync>),
    };
    let started = std::time::Instant::now();
    let mut measured = measurer(&sample).await?;
    let renderer_current = match renderer.tools {
        Some(tools) => tools.is_current().await,
        None => true,
    };
    let encoder_current = deps
        .transcode
        .fel_identity_for_encoder(&renderer.scanner, encoder)
        .await?
        == request.backend_identity;
    if !renderer_current
        || !encoder_current
        || !source.unchanged().await
        || source.reopen(file).await.is_err()
    {
        return Err("the renderer, encoder or source changed during FEL qualification".into());
    }
    let now = super::now_ms();
    let verdict = if let Some(reason) = &measured.refused {
        q::FelVerdict::renderer_refused(identity, file.size, file.mtime, now, reason)
    } else if measured.windows.is_empty() {
        q::FelVerdict::unmeasurable(identity, file.size, file.mtime, now)
    } else {
        q::FelVerdict::from_windows(
            identity,
            file.size,
            file.mtime,
            now,
            measured.windows,
            &mut measured.served,
            &mut measured.dropped,
        )
        .ok_or("FEL qualification produced no samples")?
    };
    // A persisted verdict is readiness for a foreground continuation. No
    // measurement child remains, and its GPU/CPU claim must be gone before
    // another task can read that readiness from the replicated store: every
    // stage group was closed and reaped, so this is the last clone of the
    // charge, and a clone still held elsewhere means a child may outlive it.
    drop(sample);
    drop(source);
    drop(Arc::into_inner(charge).ok_or("a FEL measurement child outlived its stage")?);
    let stored = deps
        .store
        .put_dv_fel_verdict(
            file.id,
            file.size,
            file.mtime,
            &serde_json::to_value(q::FelRecipeVerdict {
                request,
                verdict: verdict.clone(),
                encoder: Some(encoder_class),
            })
            .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    if !stored {
        return Err("the title changed before its FEL verdict was stored".into());
    }
    tracing::info!(
        target: "plurxd::dv",
        file_id = file.id,
        admitted = verdict.admitted,
        windows = verdict.windows.len(),
        refused = verdict.refused.as_deref(),
        served_mean = verdict.served_mean,
        dropped_mean = verdict.dropped_mean,
        served_p99 = verdict.served_p99,
        dropped_p99 = verdict.dropped_p99,
        seconds = started.elapsed().as_secs(),
        "FEL qualification measured"
    );
    Ok(Qualification::Stored(verdict))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exited(code: i32) -> std::io::Result<std::process::ExitStatus> {
        use std::os::unix::process::ExitStatusExt;
        Ok(std::process::ExitStatus::from_raw(code << 8))
    }

    #[test]
    fn only_a_listed_content_refusal_on_exit_1_settles_the_title() {
        let log = "Rendering window\nProbe failed: fresh P7 FEL profile\n";
        assert_eq!(
            renderer_content_refusal(Some(&exited(1)), log),
            Some("fresh P7 FEL profile")
        );
        assert_eq!(
            renderer_content_refusal(Some(&exited(1)), "RPU parser rejected input: bad crc\n"),
            Some(RPU_PARSER_REFUSAL)
        );
        // The last refusal line decides.
        let later = "Probe failed: parsed RPU header\nProbe failed: out of memory\n";
        assert_eq!(renderer_content_refusal(Some(&exited(1)), later), None);
        for (status, log) in [
            (
                Some(exited(1)),
                "Probe failed: could not allocate the output frame\n",
            ),
            (
                Some(exited(1)),
                "Probe failed: fresh P7 FEL profile with more\n",
            ),
            (
                Some(exited(1)),
                "Probe failed: CCM 001 composition shader dispatch\n",
            ),
            (
                Some(exited(1)),
                "Probe failed: CCM 001 composition: mapping table upload\n",
            ),
            (Some(exited(2)), "Probe failed: fresh P7 FEL profile\n"),
            (Some(exited(0)), "Probe failed: fresh P7 FEL profile\n"),
            (
                Some(Err(std::io::Error::other("wait failed"))),
                "Probe failed: fresh P7 FEL profile\n",
            ),
            (None, "Probe failed: fresh P7 FEL profile\n"),
            (Some(exited(1)), ""),
        ] {
            assert_eq!(
                renderer_content_refusal(status.as_ref(), log),
                None,
                "{log:?}"
            );
        }
    }

    #[test]
    fn the_renderers_exit_says_what_a_failed_window_means() {
        type Status = std::io::Result<std::process::ExitStatus>;
        fn error(status: Option<&Status>, log: &str) -> WindowError {
            window_error(status, log, "failure".into())
        }
        assert!(matches!(error(Some(&exited(4)), ""), WindowError::Unpaired));
        assert!(matches!(
            error(Some(&exited(1)), "Probe failed: fresh P7 FEL profile\n"),
            WindowError::Refused("fresh P7 FEL profile")
        ));
        assert!(matches!(
            error(Some(&exited(1)), "Probe failed: actual split PTS\n"),
            WindowError::Renderer(_)
        ));
        // A kill, another exit, a failed consumer or an unreaped child says
        // nothing about the source.
        use std::os::unix::process::ExitStatusExt;
        let killed = Ok(std::process::ExitStatus::from_raw(9));
        let unreaped = Err(std::io::Error::other("wait failed"));
        for status in [
            Some(&killed),
            Some(&unreaped),
            Some(&exited(0)),
            Some(&exited(3)),
            None,
        ] {
            assert!(
                matches!(error(status, ""), WindowError::Failed(_)),
                "{status:?}"
            );
        }
    }

    /// Sample a title of 9000 ms, whose slots are 1000 ms apart, with `answer`
    /// in place of the renderer (`Ok(lit)`): the positions rendered, and the
    /// measurement.
    async fn sampled(
        answer: impl Fn(i64) -> Result<bool, WindowError>,
    ) -> (Vec<i64>, Result<Measurement, String>) {
        let mut asked = Vec::new();
        let measured = measure_with(9_000, q::WINDOWS, |at_ms| {
            asked.push(at_ms);
            std::future::ready(answer(at_ms).map(|lit| {
                let score = WindowScore {
                    start_ms: at_ms,
                    served_mean: 1.0,
                    served_p99: 1.0,
                    dropped_mean: 2.0,
                    dropped_p99: 2.0,
                    samples: 1,
                };
                lit.then(|| (score, vec![1.0], vec![2.0]))
            }))
        })
        .await;
        (asked, measured)
    }

    #[tokio::test]
    async fn one_window_whose_layers_do_not_match_settles_the_title() {
        let refused = |measured: Result<Measurement, String>| measured.expect("settled").refused;
        let undecodable = || Err(WindowError::Renderer("exit 1".into()));

        // A healthy title renders the same eight positions as ever.
        let (asked, measured) = sampled(|_| Ok(true)).await;
        assert_eq!(asked, (1..=8).map(|slot| slot * 1000).collect::<Vec<_>>());
        let measured = measured.expect("healthy");
        assert_eq!(measured.windows.len(), q::WINDOWS);
        assert!(measured.refused.is_none());

        // The layers part between two samples, after enough matching windows
        // to judge the title: it is refused all the same, and at once.
        let (asked, measured) = sampled(|at_ms| {
            if at_ms < 7_000 {
                Ok(true)
            } else {
                Err(WindowError::Unpaired)
            }
        })
        .await;
        assert_eq!(asked.len(), 7);
        assert_eq!(
            refused(measured).as_deref(),
            Some("dv_el_pairing_refused: checked at 7 s")
        );

        // A sample holds the lost picture itself: the next position settles
        // it, also in the last slot, whose alternate comes after it.
        for (gap, asked_to) in [(3_000, 3_500), (8_000, 8_500)] {
            let (asked, measured) = sampled(|at_ms| match at_ms {
                at_ms if at_ms < gap => Ok(true),
                at_ms if at_ms == gap => undecodable(),
                _ => Err(WindowError::Unpaired),
            })
            .await;
            assert_eq!(asked.last(), Some(&asked_to));
            assert!(refused(measured).is_some());
        }

        // So does a content refusal there.
        let (_, measured) = sampled(|at_ms| {
            if at_ms == 1_000 {
                undecodable()
            } else {
                Err(WindowError::Refused("fresh P7 FEL profile"))
            }
        })
        .await;
        assert_eq!(refused(measured).as_deref(), Some("fresh P7 FEL profile"));

        // The next window is fine, so the first one was a failed attempt,
        // which is tried again. Other failures render nothing more.
        let (asked, measured) = sampled(|at_ms| {
            if at_ms == 3_000 {
                undecodable()
            } else {
                Ok(true)
            }
        })
        .await;
        assert_eq!(asked, [1_000, 2_000, 3_000, 3_500]);
        assert!(measured.is_err_and(|error| error.contains("exit 1")));
        let (asked, measured) = sampled(|_| Err(WindowError::Failed("killed".into()))).await;
        assert_eq!(asked, [1_000]);
        assert!(measured.is_err());
    }

    /// The renderer's literal `require_content` messages, each call's last
    /// argument, and the composer's parameter checks, which one call passes on:
    /// every one must be a listed refusal, and every listed refusal one of them.
    #[test]
    fn every_renderer_content_refusal_is_listed() {
        let header = include_str!("../../../../tools/dv_processing/fel_renderer.h");
        let mut found = std::collections::BTreeSet::new();
        let mut dynamic = 0;
        for (at, _) in header.match_indices("require_content(").skip(1) {
            let body = &header[at + "require_content(".len()..];
            let (mut depth, mut quoted, mut last_comma, mut end) = (0, false, 0, 0);
            for (i, c) in body.char_indices() {
                match c {
                    '"' => quoted = !quoted,
                    _ if quoted => {}
                    '(' => depth += 1,
                    ')' if depth == 0 => {
                        end = i;
                        break;
                    }
                    ')' => depth -= 1,
                    ',' if depth == 0 => last_comma = i + 1,
                    _ => {}
                }
            }
            let message = &body[last_comma..end];
            let literals: Vec<&str> = message.split('"').skip(1).step_by(2).collect();
            if literals.iter().all(|literal| literal.is_empty()) {
                dynamic += 1;
                continue;
            }
            found.extend(literals.into_iter().filter(|literal| !literal.is_empty()));
        }
        assert_eq!(
            dynamic, 1,
            "only the CCM 001 composer's own reason is dynamic"
        );
        let composer = include_str!("../../../../tools/dv_processing/fel_compose.h");
        let checks = composer
            .split_once("fel_compose_check(const")
            .and_then(|(_, rest)| rest.split_once("return fel_compose_check(p);"))
            .expect("the composer's parameter checks")
            .0;
        found.extend(
            checks
                .split("return \"")
                .skip(1)
                .filter_map(|rest| rest.split('"').next()),
        );
        let listed: std::collections::BTreeSet<&str> =
            RENDERER_CONTENT_REFUSALS.iter().copied().collect();
        assert_eq!(found, listed);
        assert!(header.contains(&format!("\"{RPU_PARSER_REFUSAL}: %s\\n\"")));
    }

    /// A window that stops short names how far it got, and the stage's
    /// error carries every child's exit, the helper log and the consumer's
    /// stderr instead of the bare short read (titles looped for days on
    /// "the window ended early" with the cause discarded).
    #[tokio::test]
    async fn a_short_window_reports_its_count_and_the_childrens_evidence() {
        use std::os::unix::process::ExitStatusExt;
        let pictures = vec![0_u8; 64 * 64 * 6 * 3 + 7];
        let short = lattices(pictures.as_slice(), (64, 64))
            .await
            .expect_err("three pictures are not a window");
        assert!(
            short.starts_with(&format!(
                "the window ended early after 3 of {} 64x64 pictures",
                q::WINDOW_FRAMES
            )),
            "{short}"
        );
        let error = stage_failure(
            "FEL qualification render fel rgb48",
            Some(&short),
            &[
                Ok(std::process::ExitStatus::from_raw(256)),
                Ok(std::process::ExitStatus::from_raw(0)),
            ],
            &format!("{}enhancement layer lost", "x".repeat(2_000)),
            "pipe:0: Invalid data found",
        );
        assert!(error.contains("render fel rgb48 failed: the window ended early after 3"));
        assert!(error.contains("exit status: 1"), "{error}");
        assert!(error.contains("enhancement layer lost"));
        assert!(error.len() < 1_200, "the helper log is bounded to its tail");
        assert!(error.ends_with("consumer: pipe:0: Invalid data found"));
    }

    /// The real child can use the evidence directory and NUT writer, while
    /// the parent's original source descriptor remains close-on-exec.
    #[tokio::test]
    async fn fel_output_handoff_withholds_original_source_and_preserves_outputs() {
        use std::io::Read;
        use std::os::unix::fs::MetadataExt;
        let root = crate::test_tempdir().expect("FEL output fixture");
        let original = root.path().join("original.bin");
        std::fs::write(&original, b"original movie source").expect("original bytes");
        let source = std::fs::File::open(original).expect("held original source");
        let identity = source.metadata().expect("source identity");
        let evidence = root.path().join("evidence");
        std::fs::create_dir(&evidence).expect("private output directory");
        let directory = plurx_core::fs_secure::open_directory_nofollow_blocking(&evidence)
            .expect("held output directory");
        let (mut read, write) = std::io::pipe().expect("NUT pipe");
        let write: std::fs::File = std::os::fd::OwnedFd::from(write).into();
        let mut command =
            tokio::process::Command::new(std::env::current_exe().expect("test image"));
        command
            .args([
                "--exact",
                "source_probe::fel_qualification::tests::fel_output_handoff_fixture",
                "--nocapture",
            ])
            .env_clear()
            .env("PLURX_FEL_OUTPUT_SOURCE_DEVICE", identity.dev().to_string())
            .env("PLURX_FEL_OUTPUT_SOURCE_INODE", identity.ino().to_string());
        // The source-only compiler's verified SDK supplies shared libraries.
        // Preserve only loader paths needed by this same test executable.
        for name in ["LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        assert!(
            inherit_renderer_outputs(
                &mut command,
                &directory,
                &source,
                crate::producer_spawn::ChildStdios::CAPTURED,
                ArgumentProfile::Default,
            )
            .is_err(),
            "a regular source file must never qualify as an output pipe"
        );
        inherit_renderer_outputs(
            &mut command,
            &directory,
            &write,
            crate::producer_spawn::ChildStdios::CAPTURED,
            ArgumentProfile::Default,
        )
        .expect("output-only handoff");
        assert!(
            !plurx_core::process::source_lifetime::has_descriptor_handoff(command.as_std()),
            "the audited outputs do not clear or require a raw-source exemption"
        );
        // This isolated self-exec needs the fixture values and loader paths
        // above. The service API clears them, making the child return before
        // exercising its descriptor checks. Preserve this
        // explicitly cleared configuration through the same bounded owner.
        let output = plurx_core::process::source_lifetime::mediated(
            plurx_core::process::bounded::output_command_inherited_env(
                &mut command,
                Duration::from_secs(10),
                32 * 1024,
                ChildWork::background("FEL output-only handoff fixture"),
            ),
        )
        .await
        .expect("owned output fixture");
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        // The command's prepared hook pins a duplicate of the output writer
        // until the command is dropped, exactly as render_owned releases its
        // helper command. Reading to the end needs every parent writer closed.
        drop(command);
        drop(write);
        let mut bytes = Vec::new();
        read.read_to_end(&mut bytes).expect("settled NUT output");
        assert_eq!(bytes, b"NUT output only");
    }

    #[tokio::test]
    async fn fel_stage_cancellation_keeps_close_owner_and_reaps_both_children() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let root = crate::test_tempdir().expect("FEL cancellation fixture");
        let source_path = root.path().join("physical-source");
        std::fs::write(&source_path, b"held source").expect("physical source");
        let source = std::fs::File::open(source_path).expect("held source descriptor");
        let anchor_path = root.path().join("read-join.anchor");
        let anchor = std::fs::File::create_new(&anchor_path).expect("lifetime anchor");
        anchor.lock().expect("physical read owns anchor");
        let contender = std::fs::File::open(&anchor_path).expect("same inode contender");
        let mut stage = QualificationStage::new(None);
        let mut pids = Vec::new();
        for index in 0..2 {
            let marker = root.path().join(format!("child-{index}.ready"));
            let mut command =
                tokio::process::Command::new(std::env::current_exe().expect("test image"));
            command
                .args([
                    "--exact",
                    "source_probe::fel_qualification::tests::fel_output_handoff_fixture",
                    "--nocapture",
                ])
                .env("PLURX_FEL_STAGE_WAIT", &marker)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let child = plurx_core::process::source_lifetime::mediated(async {
                plurx_core::process::spawn_job_owned(
                    &mut command,
                    ChildWork::background("FEL cancellation stage fixture"),
                )
            })
            .await
            .expect("owned stage child");
            pids.push(child.0.id().expect("child process identity"));
            stage.children.push(child);
            tokio::time::timeout(Duration::from_secs(10), async {
                while !marker.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("child ready");
        }
        let (allow_close, close_allowed) = tokio::sync::oneshot::channel();
        let (close_finished, close_observed) = tokio::sync::oneshot::channel();
        stage.input_close = Some(tokio::spawn(async move {
            let held_source = source;
            let read_anchor = anchor;
            close_allowed.await.map_err(std::io::Error::other)?;
            drop(held_source);
            drop(read_anchor);
            let _ = close_finished.send(());
            Ok(())
        }));
        let settled = Arc::new(AtomicBool::new(false));
        let published = Arc::clone(&settled);
        let close = tokio::spawn(async move {
            stage.close_and_wait().await;
            published.store(true, Ordering::Release);
        });
        tokio::task::yield_now().await;
        close.abort();
        assert!(close
            .await
            .expect_err("close future cancelled")
            .is_cancelled());
        assert!(
            !settled.load(Ordering::Acquire),
            "abandonment cannot publish physical settlement"
        );
        assert!(
            matches!(contender.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
            "abandoning the waiter cannot release the real read anchor"
        );
        tokio::time::timeout(Duration::from_secs(10), async {
            while plurx_core::process::priority::running()
                .iter()
                .any(|child| pids.contains(&child.pid))
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both child registrations survive through real reap");
        allow_close
            .send(())
            .expect("the detached physical-close owner is still alive");
        tokio::time::timeout(Duration::from_secs(10), close_observed)
            .await
            .expect("physical close completed")
            .expect("close receipt");
        contender
            .try_lock()
            .expect("anchor available only after source close");
        assert!(!settled.load(Ordering::Acquire));
    }

    #[test]
    fn fel_output_handoff_fixture() {
        use std::io::Write;
        use std::os::fd::BorrowedFd;
        if let Some(marker) = std::env::var_os("PLURX_FEL_STAGE_WAIT") {
            std::fs::write(marker, b"ready").expect("stage child ready");
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        let Ok(device) = std::env::var("PLURX_FEL_OUTPUT_SOURCE_DEVICE") else {
            return;
        };
        let device: u64 = device.parse().expect("original source device");
        let inode: u64 = std::env::var("PLURX_FEL_OUTPUT_SOURCE_INODE")
            .expect("original source inode")
            .parse()
            .expect("inode integer");
        for entry in std::fs::read_dir("/proc/self/fd").expect("child descriptor census") {
            let entry = entry.expect("child descriptor");
            let Ok(fd) = entry.file_name().to_string_lossy().parse::<i32>() else {
                continue;
            };
            let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: fstat initializes the complete output on success.
            if unsafe { libc::fstat(fd, metadata.as_mut_ptr()) } == 0 {
                let metadata = unsafe { metadata.assume_init() };
                assert_ne!(
                    (metadata.st_dev, metadata.st_ino),
                    (device, inode),
                    "original source escaped through descriptor {fd}"
                );
            }
        }
        let mut directory = std::mem::MaybeUninit::<libc::stat>::uninit();
        assert_eq!(unsafe { libc::fstat(4, directory.as_mut_ptr()) }, 0);
        assert_eq!(
            unsafe { directory.assume_init() }.st_mode & libc::S_IFMT,
            libc::S_IFDIR
        );
        let mut output = std::mem::MaybeUninit::<libc::stat>::uninit();
        assert_eq!(unsafe { libc::fstat(5, output.as_mut_ptr()) }, 0);
        assert_eq!(
            unsafe { output.assume_init() }.st_mode & libc::S_IFMT,
            libc::S_IFIFO
        );
        let flags = unsafe { libc::fcntl(5, libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(flags & libc::O_ACCMODE, libc::O_WRONLY);
        // SAFETY: descriptor 5 is the fixture's validated inherited NUT writer.
        let writer = unsafe { BorrowedFd::borrow_raw(5) }
            .try_clone_to_owned()
            .expect("writer reference");
        std::fs::File::from(writer)
            .write_all(b"NUT output only")
            .expect("NUT bytes");
    }

    fn document() -> serde_json::Value {
        serde_json::json!({"format":{"start_time":"0.000000"},"streams":[
            {"index":0,"codec_type":"video","width":3840,"height":2160,
             "r_frame_rate":"24000/1001","time_base":"1/1000","start_pts":0}]})
    }

    #[test]
    fn windows_are_spread_through_the_title_on_the_picture_grid() {
        let clock = Clock::from_document(&document()).expect("clock");
        assert_eq!(clock.rate, (24000, 1001));
        let duration_ms = 7_200_000;
        let positions = q::sample_positions(duration_ms, q::WINDOWS);
        assert_eq!(positions[0], [800_000, 1_200_000]);
        let (start, end) = clock.window_at(positions[0][0]).expect("window");
        // 800 s in: picture 19180 of a 23.976 fps title.
        let exact = |(n, d): Instant, frame: i64| {
            i128::from(n) * 24000 == i128::from(frame * 1001) * i128::from(d)
        };
        assert!(exact(start, 19180), "{start:?}");
        assert!(exact(end, 19180 + 48), "{end:?}");
        let last = clock.window_at(positions[7][1]).expect("last alternate");
        assert!(last.1 .0 as f64 / f64::from(last.1 .1) < duration_ms as f64 / 1000.0);
    }

    #[test]
    fn window_timestamps_carry_the_held_source_origin() {
        let mut document = document();
        document["streams"][0]["time_base"] = "1/90000".into();
        document["streams"][0]["start_pts"] = 4500.into();
        let clock = Clock::from_document(&document).expect("clock");
        assert_eq!(clock.origin, (1, 20));
        let (start, _) = clock.window_at(24_000).expect("window");
        // 0.05 s + 575 pictures of 1001/24000 s.
        let exact = 0.05 + 575.0 * 1001.0 / 24000.0;
        assert!((start.0 as f64 / f64::from(start.1) - exact).abs() < 1e-12);
    }

    #[test]
    fn an_unobserved_origin_or_cadence_is_refused() {
        let mut document = document();
        document["streams"][0]
            .as_object_mut()
            .expect("stream")
            .remove("start_pts");
        assert!(Clock::from_document(&document).is_err());
        let mut document = self::document();
        document["streams"][0]["r_frame_rate"] = "0/0".into();
        assert!(Clock::from_document(&document).is_err());
    }

    #[test]
    fn reduced_fel_output_retains_native_bl_shape_and_freezes_export_clock() {
        let mut clock = Clock::from_document(&document()).expect("source clock");
        let native = clock.raster;
        clock.raster = (1920, 1080);
        let args = helper_args(
            &clock,
            clock.window_at(0).expect("window"),
            "fel",
            YUV420P10_EXPORT,
        );
        assert_eq!(
            (&args[4], &args[5]),
            (&native.0.to_string(), &native.1.to_string())
        );
        assert_eq!(
            (&args[15], &args[16]),
            (&"1920".to_owned(), &"1080".to_owned())
        );
        assert_eq!(args[17], q::FelRecipeOutput::EXPORT);
        let envelope = plurx_core::transcode::EnhancementRateEnvelope::resolve(
            20_000,
            plurx_core::transcode::EnhancementRateProvenance::ExplicitEncode,
            1920,
            1080,
            clock.rate,
            true,
            Default::default(),
        )
        .expect("rung envelope");
        let output =
            q::FelRecipeOutput::new(u32::from(clock.video_index), clock.raster, clock.rate);
        let scaled = q::FelRecipeRequest::new("a".repeat(64), 1, 1, envelope, output);
        assert!(scaled.valid());
        let native_request = q::FelRecipeRequest::new(
            "a".repeat(64),
            1,
            1,
            envelope,
            q::FelRecipeOutput::new(u32::from(clock.video_index), native, clock.rate),
        );
        assert_ne!(scaled.identity, native_request.identity);
        assert!(
            !native_request.valid(),
            "1080p level cannot qualify native4K export"
        );
        // Even when both rasters fit the same level, their pixel evidence stays distinct.
        let other = q::FelRecipeRequest::new(
            "a".repeat(64),
            1,
            1,
            envelope,
            q::FelRecipeOutput::new(u32::from(clock.video_index), (1280, 720), clock.rate),
        );
        assert!(other.valid());
        assert_ne!(scaled.identity, other.identity);
    }

    #[test]
    fn helper_argv_is_the_streaming_protocol_with_the_requested_export() {
        let clock = Clock::from_document(&document()).expect("clock");
        let args = helper_args(
            &clock,
            ((1001, 24000), (49049, 24000)),
            "base-rpu",
            BASE_RGB48_EXPORT,
        );
        assert_eq!(
            args,
            [
                "/proc/self/fd/3",
                "/proc/self/fd/4",
                "0",
                "48",
                "3840",
                "2160",
                "0",
                "0",
                "0",
                "bt2020-pq-master-clip",
                "/proc/self/fd/5",
                "1001/24000",
                "49049/24000",
                "512",
                "base-rpu",
                "3840",
                "2160",
                "pq-bilinear-rgb48-v1",
                "--held-source-origin",
                "0/1",
            ]
        );
    }

    #[test]
    fn the_window_encode_is_the_routes_recipe() {
        let clock = Clock::from_document(&document()).expect("clock");
        let args = encode_args(
            &clock,
            60_000,
            plurx_core::transcode::Encoder::Vaapi,
            Some(plurx_core::transcode::VaapiHdrPolicy::MesaRadeonsiVbaq),
            Path::new("/x/served.mp4"),
        )
        .expect("args");
        let value = |flag: &str| {
            args.iter()
                .position(|arg| arg == flag)
                .map(|at| args[at + 1].as_str())
        };
        let input = args.iter().position(|arg| arg == "-i").expect("input");
        assert_eq!(value("-r"), Some("24000/1001"));
        assert!(args.iter().position(|arg| arg == "-r").expect("grid") < input);
        assert_eq!(value("-c:v"), Some("hevc_vaapi"));
        assert_eq!(value("-b:v"), Some("60000k"));
        assert_eq!(value("-maxrate"), Some("90000k"));
        assert_eq!(value("-bufsize"), Some("120000k"));
        assert_eq!(value("-compression_level"), Some("0"));
        assert_eq!(value("-bf"), Some("0"));
        assert_eq!(value("-g"), Some("48"));
        assert_eq!(value("-qmax"), None);
        assert_eq!(args.last().map(String::as_str), Some("/x/served.mp4"));
    }

    #[test]
    fn intel_and_nvidia_windows_use_the_actual_production_encoder_without_amd_flags() {
        use plurx_core::transcode::Encoder;
        let clock = Clock::from_document(&document()).expect("clock");
        for (encoder, codec, upload) in [
            (Encoder::Vaapi, "hevc_vaapi", true),
            (Encoder::Nvenc, "hevc_nvenc", false),
        ] {
            let args = encode_args(&clock, 60_000, encoder, None, Path::new("/x/served.mp4"))
                .expect("vendor recipe");
            let value = |flag: &str| {
                args.iter()
                    .position(|arg| arg == flag)
                    .map(|at| args[at + 1].as_str())
            };
            assert_eq!(value("-c:v"), Some(codec));
            assert_eq!(value("-compression_level"), None);
            assert_eq!(value("-bf"), Some("0"));
            assert_eq!(value("-maxrate"), Some("90000k"));
            assert_eq!(value("-bufsize"), Some("120000k"));
            assert_eq!(value("-vaapi_device").is_some(), upload);
            let filter = value("-vf").expect("picture contract");
            assert_eq!(filter.contains("hwupload"), upload);
            // 10-bit 4:2:0 either way: VA-API uploads p010 surfaces (an
            // output -pix_fmt on hardware frames would force a conversion),
            // NVENC takes p010le system frames.
            assert!(filter.contains("format=p010le"));
            assert_eq!(value("-pix_fmt"), (!upload).then_some("p010le"));
        }
    }

    #[test]
    fn encoded_pictures_use_the_validated_absolute_pq_inverse() {
        let filter = |args: Vec<String>| {
            args.windows(2)
                .find(|pair| pair[0] == "-vf")
                .expect("filter")[1]
                .clone()
        };
        assert_eq!(filter(rgb48_args("pipe:0", true)), "format=rgb48le");
        assert_eq!(
            filter(rgb48_args("/x/served.mp4", false)),
            q::RGB48_FROM_PQ_YUV_FILTER.trim()
        );
    }

    /// Every stage child runs the threads its charge (`CONSUMER_THREADS`)
    /// pays for: one decoder thread before its input, one filter thread.
    #[test]
    fn every_stage_child_is_capped_to_the_threads_it_is_charged() {
        let clock = Clock::from_document(&document()).expect("clock");
        let encode = encode_args(
            &clock,
            60_000,
            plurx_core::transcode::Encoder::Vaapi,
            Some(plurx_core::transcode::VaapiHdrPolicy::MesaRadeonsiVbaq),
            Path::new("/x/served.mp4"),
        )
        .expect("args");
        for args in [
            encode,
            rgb48_args("pipe:0", true),
            rgb48_args("/x/served.mp4", false),
        ] {
            let input = args.iter().position(|arg| arg == "-i").expect("input");
            let at = |flag: &str| {
                args.windows(2)
                    .position(|pair| pair[0] == flag && pair[1] == "1")
                    .unwrap_or_else(|| panic!("{flag} 1 missing from {args:?}"))
            };
            assert!(at("-threads") < input, "{args:?}");
            assert!(at("-filter_threads") < input, "{args:?}");
            assert_eq!(
                args.iter().filter(|arg| *arg == "-threads").count(),
                1,
                "{args:?}"
            );
        }
        assert_eq!(CONSUMER_THREADS, 3);
    }

    /// The helper's own decoder report decides: a software decode under a GPU
    /// admission is refused, a missing report is an error.
    #[test]
    fn the_helpers_decoder_report_decides_a_software_decode() {
        let trace = |mode: &str| {
            format!(
                "{{\"kind\":\"frame\"}}\n{{\"kind\":\"decoder\",\"mode\":\"{mode}\",\"reason\":\"\"}}\n"
            )
        };
        assert_eq!(decoded_in_software(&trace("vaapi")), Ok(false));
        assert_eq!(decoded_in_software(&trace("software")), Ok(true));
        assert!(decoded_in_software("{\"kind\":\"frame\"}").is_err());
    }

    /// A fixture measurement: four 250 ms beats, each checking the
    /// qualification's cancellation (as every real stage does), then eight
    /// windows.
    fn slow_measurement<'a>(
        sample: &'a Sample<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Measurement, String>> + Send + 'a>>
    {
        Box::pin(async move {
            for _ in 0..4 {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if sample.cancel.is_cancelled() {
                    return Err("FEL qualification was preempted or cancelled".into());
                }
            }
            let window = WindowScore {
                start_ms: 0,
                served_mean: 3.0,
                served_p99: 9.7,
                dropped_mean: 2.9,
                dropped_p99: 6.6,
                samples: 2,
            };
            Ok(Measurement {
                windows: vec![window; q::WINDOWS],
                served: vec![3.0; 16],
                dropped: vec![2.9; 16],
                refused: None,
            })
        })
    }

    struct QualificationFixture {
        store: std::sync::Arc<dyn plurx_core::store::Store>,
        transcode: std::sync::Arc<crate::transcode::TranscodeManager>,
        runtime_cache_dir: std::path::PathBuf,
    }

    impl QualificationFixture {
        fn deps(&self) -> QualificationDeps<'_> {
            QualificationDeps {
                store: self.store.as_ref(),
                transcode: self.transcode.as_ref(),
                runtime_cache: &self.runtime_cache_dir,
            }
        }
    }

    async fn qualification_fixture(
        dir: &Path,
    ) -> (QualificationFixture, plurx_core::domain::MediaFile, String) {
        qualification_fixture_with_threads(dir, 9).await
    }

    async fn qualification_fixture_with_threads(
        dir: &Path,
        threads: usize,
    ) -> (QualificationFixture, plurx_core::domain::MediaFile, String) {
        use plurx_core::domain::{
            DolbyVisionFacts, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult,
        };
        use plurx_core::store::{SqliteStore, Store};
        use std::sync::Arc;
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        // One title worker (1), two GPU decode contexts and three helper
        // workers, plus the qualification consumer (3).
        // This fixture tests custody, not the host's physical CPU capacity.
        store
            .put_setting(
                plurx_core::store::keys::SW_POOL_THREADS,
                &threads.to_string(),
            )
            .await
            .expect("synthetic title and GPU graph budget");
        let caps = plurx_core::transcode::EncoderCaps {
            vaapi: true,
            vaapi_hdr_policy: Some(plurx_core::transcode::VaapiHdrPolicy::MesaRadeonsiVbaq),
            vaapi_driver: Some("Mesa Gallium driver for AMD fixture (radeonsi)".into()),
            ..Default::default()
        };
        let runtime_cache_dir = dir.join("runtime");
        let transcode = Arc::new(
            crate::transcode::TranscodeManager::new(
                Arc::clone(&store),
                runtime_cache_dir.clone(),
                caps,
                plurx_core::transcode::Pipeline::Cpu,
            )
            .with_hdr10_passthrough_vaapi(true),
        );
        assert_eq!(transcode.software_budget().await, threads);
        std::fs::create_dir_all(&runtime_cache_dir).expect("runtime");
        let state = QualificationFixture {
            store: Arc::clone(&store),
            transcode,
            runtime_cache_dir,
        };
        for key in [
            plurx_core::store::keys::DV_HDR_PROCESSING,
            plurx_core::store::keys::DV_FEL_REENCODE,
        ] {
            store.put_setting(key, "1").await.expect("setting");
        }
        let library = store
            .create_library(&NewLibrary {
                name: "fel".into(),
                kind: LibraryKind::Movies,
                paths: vec![dir.into()],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "fel".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let path = dir.join("fel.mkv");
        std::fs::write(&path, b"fixture source").expect("source");
        let (size, mtime) = super::super::snapshot(&path).await.expect("snapshot");
        let document = document().to_string();
        let id = store
            .upsert_file(
                item,
                path.to_str().expect("path"),
                size,
                mtime,
                &ProbeResult {
                    video_codec: Some("hevc".into()),
                    duration_ms: Some(7_200_000),
                    dolby_vision: DolbyVisionFacts {
                        profile: Some(7),
                        el_present: Some(true),
                        rpu_present: Some(true),
                        ..Default::default()
                    },
                    raw_json: Some(document.clone()),
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        let file = store.get_file(id).await.expect("file").expect("file");
        (state, file, document)
    }

    /// Run the real title quality measurement on a task-owned in-memory store.
    /// PLURX_DV_WINDOW_SOURCE names the mounted P7 FEL movie; optional
    /// PLURX_DV_QUALIFY_ENCODER is vaapi/qsv/nvenc (the saved preference).
    /// PLURX_DV_FEL_VERDICT_OUT preserves the real source-bound receipt.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "requires an actual P7 FEL source, deployed renderer and actual GPU/driver"]
    async fn actual_vendor_fel_qualification_measures_and_stores_its_own_recipe() {
        use std::sync::Arc;
        let _ = tracing_subscriber::fmt()
            .with_test_writer()
            .with_env_filter("warn,plurxd::dv=info")
            .try_init();
        let dir = crate::test_tempdir().expect("owned physical qualification scratch");
        let (mut state, seed, _) = qualification_fixture_with_threads(dir.path(), 16).await;
        let source = std::path::PathBuf::from(
            std::env::var("PLURX_DV_WINDOW_SOURCE").expect("actual source"),
        );
        let probe = plurx_core::scan::probe::probe(&source)
            .await
            .expect("actual held source probe");
        assert_eq!(probe.dolby_vision.profile, Some(7));
        assert_eq!(probe.dolby_vision.el_present, Some(true));
        let (size, mtime) = super::super::snapshot(&source)
            .await
            .expect("actual source identity");
        let id = state
            .store
            .upsert_file(
                seed.item_id,
                source.to_str().expect("source path"),
                size,
                mtime,
                &probe,
            )
            .await
            .expect("actual title");
        let file = state
            .store
            .get_file(id)
            .await
            .expect("source")
            .expect("source row");
        let document = state
            .store
            .get_file_probe_json(id)
            .await
            .expect("probe")
            .expect("probe document");
        let caps = plurx_core::transcode::detect_encoders(&crate::ffmpeg::ffmpeg_bin()).await;
        let preference =
            std::env::var("PLURX_DV_QUALIFY_ENCODER").unwrap_or_else(|_| "auto".into());
        state
            .store
            .put_setting(plurx_core::store::keys::HWACCEL, &preference)
            .await
            .expect("actual preference");
        let vaapi_proved =
            caps.vaapi && crate::ffmpeg::has_hdr10_passthrough_vaapi(caps.vaapi_hdr_policy).await;
        state.transcode = Arc::new(
            crate::transcode::TranscodeManager::new(
                Arc::clone(&state.store),
                dir.path().join("runtime"),
                caps,
                plurx_core::transcode::Pipeline::Cpu,
            )
            .with_hdr10_passthrough_vaapi(vaapi_proved)
            .with_source_identity("qualification-node".into(), uuid::Uuid::new_v4()),
        );
        let encoder = state
            .transcode
            .fel_qualification_encoder()
            .await
            .expect("actual hardware encoder");
        let tools = crate::vodencode::dv_runtime::ToolSet::capture()
            .await
            .expect("renderer identity")
            .expect("deployed helper bundle");
        let backend = state
            .transcode
            .fel_identity_for_encoder(&tools.fel_reconstruction_identity(), encoder)
            .await
            .expect("physical encoder identity");
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("real graph resource admission"),
        );
        let token = tokio_util::sync::CancellationToken::new();
        let request = state.transcode.foreground_source_request(
            &file,
            "physical-fel-qualification",
            uuid::Uuid::new_v4(),
            plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Transfer,
        );
        assert!(request.is_some(), "physical source custody is mandatory");
        let outcome = crate::source_custody::with_request(
            request,
            qualify_if_due(state.deps(), &file, &document, &tools, &admission, &token),
        )
        .await
        .expect("production quality measurement");
        let Qualification::Stored(verdict) = outcome else {
            panic!("the actual measurement did not finish: {outcome:?}");
        };
        assert!(
            !verdict.windows.is_empty(),
            "physical qualification must actually sample lit pictures"
        );
        let stored = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("stored probe")
            .expect("stored probe");
        assert!(q::pending_recipes(&stored, file.size, file.mtime).is_empty());
        let rows = serde_json::from_str::<serde_json::Value>(&stored).expect("stored JSON");
        let row = &rows[q::VARIANTS_KEY][&verdict.identity];
        let receipt: q::FelRecipeVerdict =
            serde_json::from_value(row.clone()).expect("real exact-recipe receipt");
        assert_eq!(receipt.request.backend_identity, backend);
        assert!(receipt.request.valid());
        assert!(matches!(
            q::verdict_state(Some(&stored), file.size, file.mtime, &verdict.identity),
            q::VerdictState::Current(_)
        ));
        if let Some(path) = std::env::var_os("PLURX_DV_FEL_VERDICT_OUT") {
            std::fs::write(path, serde_json::to_vec_pretty(row).expect("receipt JSON"))
                .expect("preserve real hardware receipt");
        }
        println!(
            "{}",
            serde_json::json!({"encoder":format!("{encoder:?}"),"backend_identity":backend,"receipt":row})
        );
    }

    /// Admission includes the real owned source-reader worker. A tight pool
    /// defers the exact request before measurement and releases its slot;
    /// nine threads admit the unchanged graph without downshifting its work.
    #[tokio::test]
    async fn qualification_source_reader_graph_is_over_budget_at_eight_threads_and_admitted_at_nine(
    ) {
        fn admitted_measurement<'a>(
            sample: &'a Sample<'a>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Measurement, String>> + Send + 'a>,
        > {
            Box::pin(async move {
                std::fs::write(
                    sample.runtime_cache.join("measurement-entered"),
                    b"admitted",
                )
                .map_err(|error| error.to_string())?;
                Ok(Measurement {
                    windows: Vec::new(),
                    served: Vec::new(),
                    dropped: Vec::new(),
                    refused: None,
                })
            })
        }
        for (threads, decode) in [
            (8, RendererDecode::Gpu),
            (9, RendererDecode::Gpu),
            (14, RendererDecode::Software),
            (15, RendererDecode::Software),
        ] {
            let dir = crate::test_tempdir().expect("thread admission scratch");
            let (state, file, document) =
                qualification_fixture_with_threads(dir.path(), threads).await;
            let admission = Arc::new(
                state
                    .transcode
                    .admit_dv_title(false)
                    .await
                    .expect("admit the one-thread title worker"),
            );
            let renderer_path = dir.path().join("renderer");
            let renderer = Renderer {
                scanner: "a".repeat(64),
                path: &renderer_path,
                tools: None,
                env: Vec::new(),
                decode,
            };
            let result = qualify_with(
                state.deps(),
                &file,
                &document,
                &renderer,
                &admission,
                &tokio_util::sync::CancellationToken::new(),
                admitted_measurement,
            )
            .await
            .expect("qualification admission outcome");
            let stored = state
                .store
                .get_file_probe_json(file.id)
                .await
                .expect("read exact recipe state")
                .expect("source probe document");
            let entered = state.runtime_cache_dir.join("measurement-entered").exists();
            let pending = q::pending_recipes(&stored, file.size, file.mtime);
            if threads == 8 || threads == 14 {
                // Nothing else holds the node: it can never fit the graph.
                assert!(matches!(result, Qualification::OverBudget), "{result:?}");
                assert!(
                    !entered,
                    "insufficient pool cannot start the renderer graph"
                );
                assert_eq!(pending.len(), 1);
                assert!(matches!(
                    q::verdict_state(Some(&stored), file.size, file.mtime, &pending[0].identity),
                    q::VerdictState::Missing
                ));
            } else {
                assert!(matches!(result, Qualification::Stored(_)), "{result:?}");
                assert!(
                    entered,
                    "nine threads actually enter the admitted measurement"
                );
                assert!(pending.is_empty());
            }
            assert!(!admission.has_extension(), "the graph debit is released");
            let slot = state
                .transcode
                .try_qualification_slot(tokio_util::sync::CancellationToken::new())
                .expect("qualification released its reconstruction slot");
            drop(slot);
        }
    }

    /// B1: the qualification's own GPU graph is a claim on the title job's
    /// admission, so `run_admitted_probe` (which cancels the job's work as
    /// soon as the node is not idle) does not read it as foreground pressure:
    /// the measurement runs past several idle checks and its verdict is
    /// stored, keyed to this renderer, recipe and encoder.
    #[tokio::test]
    async fn a_qualification_inside_its_title_job_is_not_preempted_by_itself_and_stores_its_verdict(
    ) {
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        // A DV display's FEL path remains independent of HDR10 processing.
        // Previously this left the request pending without invoking measurement.
        state
            .store
            .put_setting(plurx_core::store::keys::DV_HDR_PROCESSING, "0")
            .await
            .expect("HDR10 processing disabled independently");
        let admission = std::sync::Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("title admission"),
        );
        let renderer_path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &renderer_path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let token = tokio_util::sync::CancellationToken::new();
        let outcome = super::super::run_admitted_probe(
            state.transcode.as_ref(),
            &admission,
            &token,
            &tokio_util::sync::CancellationToken::new(),
            None,
            qualify_with(
                state.deps(),
                &file,
                &document,
                &renderer,
                &admission,
                &token,
                slow_measurement,
            ),
        )
        .await
        .expect("qualified");
        let Qualification::Stored(verdict) = outcome else {
            panic!("no verdict: {outcome:?}");
        };
        assert!(!token.is_cancelled(), "the job's own step is not pressure");
        assert!(!verdict.admitted);
        let stored = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        let backend = state
            .transcode
            .fel_identity(&renderer.scanner)
            .await
            .expect("backend identity");
        let clock = Clock::from_document(&serde_json::from_str(&document).expect("document"))
            .expect("clock");
        let (target, provenance) =
            plurx_core::transcode::enhancement_source_budget(&file, None).expect("source budget");
        let envelope = plurx_core::transcode::EnhancementRateEnvelope::resolve(
            target,
            provenance,
            clock.raster.0,
            clock.raster.1,
            clock.rate,
            true,
            Default::default(),
        )
        .expect("envelope");
        let identity = q::FelRecipeRequest::new(
            backend,
            file.size,
            file.mtime,
            envelope,
            q::FelRecipeOutput::new(u32::from(clock.video_index), clock.raster, clock.rate),
        )
        .identity;
        assert_eq!(
            q::verdict_state(Some(&stored), file.size, file.mtime, &identity),
            q::VerdictState::Current(verdict)
        );
        // The step's capacity and the slot are released with it.
        assert!(!admission.has_extension());
        assert!(state.transcode.fragment_worker_idle(&admission));
        assert!(
            !state
                .transcode
                .live_reconstruction_facts()
                .await
                .held_by_qualification
        );
        // With a verdict current, the next attempt does not measure again.
        let again = qualify_with(
            state.deps(),
            &file,
            &stored,
            &renderer,
            &admission,
            &token,
            slow_measurement,
        )
        .await
        .expect("not due");
        assert!(matches!(again, Qualification::NotDue), "{again:?}");
    }

    fn refused_measurement<'a>(
        _sample: &'a Sample<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Measurement, String>> + Send + 'a>>
    {
        Box::pin(async move {
            Ok(Measurement {
                windows: Vec::new(),
                served: Vec::new(),
                dropped: Vec::new(),
                refused: Some("fresh P7 FEL profile".to_owned()),
            })
        })
    }

    fn unpaired_measurement<'a>(
        _sample: &'a Sample<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Measurement, String>> + Send + 'a>>
    {
        Box::pin(measure_with(9_000, q::WINDOWS, |_| {
            std::future::ready(Err(WindowError::Unpaired))
        }))
    }

    /// 7049: the renderer refuses the title's metadata on a window. The
    /// title stores a refusal naming the reason and is not measured again.
    #[tokio::test]
    async fn a_renderer_content_refusal_is_stored_and_not_measured_again() {
        let verdict = refusal_is_stored_and_not_measured_again(refused_measurement).await;
        assert_eq!(verdict.refused.as_deref(), Some("fresh P7 FEL profile"));
        assert!(
            verdict.refusal().contains("(fresh P7 FEL profile)"),
            "{}",
            verdict.refusal()
        );
    }

    /// 5557: a lost base picture leaves the enhancement layer one picture
    /// late. The title used to fail every measurement and be tried again.
    #[tokio::test]
    async fn a_pairing_refusal_is_stored_and_not_measured_again() {
        let verdict = refusal_is_stored_and_not_measured_again(unpaired_measurement).await;
        assert_eq!(
            verdict.outcome(),
            q::FelOutcome::Refused(q::FelRefusal::LayersDoNotMatch)
        );
    }

    async fn refusal_is_stored_and_not_measured_again(measurer: Measurer) -> q::FelVerdict {
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("title admission"),
        );
        let renderer_path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &renderer_path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let token = tokio_util::sync::CancellationToken::new();
        let outcome = qualify_with(
            state.deps(),
            &file,
            &document,
            &renderer,
            &admission,
            &token,
            measurer,
        )
        .await
        .expect("qualified");
        let Qualification::Stored(verdict) = outcome else {
            panic!("no verdict: {outcome:?}");
        };
        assert!(!verdict.admitted);
        assert!(verdict.windows.is_empty());
        let stored = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        let again = qualify_with(
            state.deps(),
            &file,
            &stored,
            &renderer,
            &admission,
            &token,
            slow_measurement,
        )
        .await
        .expect("not due");
        assert!(matches!(again, Qualification::NotDue), "{again:?}");
        verdict
    }

    #[tokio::test]
    async fn live_qualification_does_not_invent_a_recipe_after_request_consumption() {
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(true)
                .await
                .expect("live admission"),
        );
        let renderer_path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &renderer_path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let before = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("probe");
        assert!(
            q::pending_recipes(before.as_deref().expect("document"), file.size, file.mtime)
                .is_empty()
        );
        let outcome = qualify_with_mode(
            state.deps(),
            &file,
            &document,
            &renderer,
            &admission,
            &tokio_util::sync::CancellationToken::new(),
            slow_measurement,
            (Some(&[]), MaintenanceRecipe::PendingOrNative),
            None,
        )
        .await
        .expect("no request is not due");
        assert!(matches!(outcome, Qualification::NotDue));
        assert_eq!(
            state
                .store
                .get_file_probe_json(file.id)
                .await
                .expect("probe"),
            before,
            "no default request or receipt may replace consumed live demand"
        );
        assert!(!admission.has_extension());
    }

    #[tokio::test]
    async fn live_qualification_measures_only_its_requested_recipe_and_preserves_departed_peers() {
        fn current_measurement<'a>(
            sample: &'a Sample<'a>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Measurement, String>> + Send + 'a>,
        > {
            assert_eq!(
                sample.clock.raster,
                (1920, 1080),
                "departed recipe must not win backend matching"
            );
            slow_measurement(sample)
        }
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(true)
                .await
                .expect("live admission"),
        );
        let path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let backend = state
            .transcode
            .fel_identity(&renderer.scanner)
            .await
            .expect("backend");
        let recipe = |width, height| {
            let envelope = plurx_core::transcode::EnhancementRateEnvelope::resolve(
                20_000,
                plurx_core::transcode::EnhancementRateProvenance::ExplicitEncode,
                width,
                height,
                (24000, 1001),
                true,
                Default::default(),
            )
            .expect("envelope");
            q::FelRecipeRequest::new(
                backend.clone(),
                file.size,
                file.mtime,
                envelope,
                q::FelRecipeOutput::new(0, (width, height), (24000, 1001)),
            )
        };
        let departed = recipe(1280, 720);
        let current = recipe(1920, 1080);
        for request in [&departed, &current] {
            assert!(state
                .store
                .request_dv_fel_variant(file.id, request)
                .await
                .expect("pending recipe"));
        }
        let allowed = vec![current.identity.clone()];
        let outcome = qualify_with_mode(
            state.deps(),
            &file,
            &document,
            &renderer,
            &admission,
            &tokio_util::sync::CancellationToken::new(),
            current_measurement,
            (Some(&allowed), MaintenanceRecipe::PendingOrNative),
            None,
        )
        .await
        .expect("exact live measurement");
        assert!(matches!(outcome, Qualification::Stored(_)));
        let stored = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("document");
        assert_eq!(
            q::pending_recipes(&stored, file.size, file.mtime),
            vec![departed]
        );
        assert!(matches!(
            q::verdict_state(Some(&stored), file.size, file.mtime, &current.identity),
            q::VerdictState::Current(_)
        ));
    }

    /// S1: a live reconstructed 8.1 preempts a running qualification through
    /// the slot: the qualification stops (no verdict), the play gets the slot.
    #[tokio::test]
    async fn a_live_play_preempts_a_running_qualification_and_gets_the_slot() {
        use plurx_core::transcode::dv_processing::DvDestination;
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("title admission"),
        );
        let renderer_path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &renderer_path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let token = tokio_util::sync::CancellationToken::new();
        let qualification = qualify_with(
            state.deps(),
            &file,
            &document,
            &renderer,
            &admission,
            &token,
            slow_measurement,
        );
        let play = async {
            // Let the qualification take the slot first.
            tokio::time::timeout(Duration::from_secs(5), async {
                while !state
                    .transcode
                    .live_reconstruction_facts()
                    .await
                    .held_by_qualification
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the qualification took the slot");
            state
                .transcode
                .acquire_reconstruction_slot(DvDestination::Profile81)
                .await
        };
        let (qualified, played) = tokio::join!(qualification, play);
        assert!(qualified.is_err(), "{qualified:?}");
        assert!(played.expect("the play takes the slot").is_some());
        assert!(token.is_cancelled());
        assert!(!admission.has_extension());
        let stored = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        assert!(
            !stored.contains(q::PROBE_KEY),
            "a preempted qualification stores no completed verdict"
        );
        assert!(!stored.contains(q::VARIANTS_KEY));
        assert_eq!(q::pending_recipes(&stored, file.size, file.mtime).len(), 1);
    }
    /// The group leader and reaper signal of a measurement abandoned
    /// mid-stage, one per test that uses [`abandoned_measurement`].
    type Abandoned = std::sync::Mutex<Option<(i32, tokio::sync::oneshot::Receiver<()>)>>;
    static ABANDONED: [Abandoned; 2] = [std::sync::Mutex::new(None), std::sync::Mutex::new(None)];

    /// A stage that starts a real child group charged with the measurement
    /// and never finishes: its owner abandons it (a panic, an aborted task,
    /// a caller's `select!`), not a cooperative cancel.
    fn abandoned_measurement<'a, const N: usize>(
        sample: &'a Sample<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Measurement, String>> + Send + 'a>>
    {
        Box::pin(async move {
            let mut command = tokio::process::Command::new("/bin/sh");
            command
                .args(["-c", "sleep 30 & wait"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let mut group = child_group::Group::start(
                &mut command,
                &tokio_util::sync::CancellationToken::new(),
                ChildWork::background("abandoned FEL measurement fixture"),
            )
            .await?;
            sample.charge_group(&mut group);
            let (_, id, _) = group.parts();
            let reaped = group.on_reaped();
            *ABANDONED[N].lock().expect("abandoned") = Some((id, reaped));
            let _group = group;
            std::future::pending::<Result<Measurement, String>>().await
        })
    }

    /// Drive `qualification` until its stage has started, then drop it
    /// there. Returns the stage's group leader and reaper signal.
    async fn abandon<const N: usize>(
        qualification: impl std::future::Future<Output = Result<Qualification, String>>,
    ) -> (i32, tokio::sync::oneshot::Receiver<()>) {
        let mut qualification = std::pin::pin!(qualification);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                tokio::select! {
                    outcome = &mut qualification => panic!("the stage never returns: {outcome:?}"),
                    () = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
                if let Some(started) = ABANDONED[N].lock().expect("abandoned").take() {
                    return started;
                }
            }
        })
        .await
        .expect("the stage started its group")
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only probes whether the unreaped pid exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// An abandoned qualification keeps the node's reconstruction slot and
    /// its job's admission extension until its stage's children are reaped,
    /// then the reaper releases both.
    #[tokio::test]
    async fn an_abandoned_qualification_keeps_its_slot_and_extension_until_its_children_are_reaped()
    {
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("title admission"),
        );
        let renderer_path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &renderer_path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let token = tokio_util::sync::CancellationToken::new();
        let (pid, reaped) = abandon::<0>(qualify_with(
            state.deps(),
            &file,
            &document,
            &renderer,
            &admission,
            &token,
            abandoned_measurement::<0>,
        ))
        .await;
        // The future is gone; on this current-thread runtime the reaper has
        // not run yet, so nothing may have been released at the drop.
        assert!(
            state
                .transcode
                .try_qualification_slot(tokio_util::sync::CancellationToken::new())
                .is_none(),
            "the slot is held while the abandoned child is unreaped"
        );
        assert!(
            admission.has_extension(),
            "the extension is held while the abandoned child is unreaped"
        );
        tokio::time::timeout(Duration::from_secs(10), reaped)
            .await
            .expect("reaped promptly")
            .expect("reaper finished");
        assert!(!alive(pid), "the leader was reaped");
        assert!(
            !admission.has_extension(),
            "the reaper released the extension"
        );
        let slot = state
            .transcode
            .try_qualification_slot(tokio_util::sync::CancellationToken::new())
            .expect("the reaper released the slot");
        drop(slot);
        assert!(
            !state
                .transcode
                .live_reconstruction_facts()
                .await
                .held_by_qualification
        );
        let stored = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        assert!(!stored.contains(q::PROBE_KEY), "no verdict was stored");
    }

    /// A live play that arrives right after a qualification was abandoned
    /// gets the slot from the reaper within its yield window, and only once
    /// the abandoned graph is gone, never beside it.
    #[tokio::test]
    async fn a_live_play_after_an_abandoned_qualification_gets_the_slot_once_its_graph_is_reaped() {
        use plurx_core::transcode::dv_processing::DvDestination;
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("title admission"),
        );
        let renderer_path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &renderer_path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let token = tokio_util::sync::CancellationToken::new();
        let (pid, _reaped) = abandon::<1>(qualify_with(
            state.deps(),
            &file,
            &document,
            &renderer,
            &admission,
            &token,
            abandoned_measurement::<1>,
        ))
        .await;
        let played = tokio::time::timeout(
            crate::transcode::QUALIFICATION_SLOT_YIELD,
            state
                .transcode
                .acquire_reconstruction_slot(DvDestination::Profile81),
        )
        .await
        .expect("the play is answered within its yield window")
        .expect("the play takes the slot");
        assert!(played.is_some(), "the reaper released the slot to the play");
        assert!(
            !alive(pid),
            "the play got the slot only after the abandoned graph was reaped"
        );
        assert!(
            token.is_cancelled(),
            "the play asked the qualification to yield"
        );
        assert!(!admission.has_extension());
    }

    /// The charge must be sole-owned before a verdict is stored: a stage
    /// that leaked a clone (a child that may outlive it) fails the
    /// measurement and stores nothing.
    #[tokio::test]
    async fn a_leaked_measurement_charge_stores_no_verdict() {
        static LEAKED: std::sync::Mutex<Option<Arc<dyn std::any::Any + Send + Sync>>> =
            std::sync::Mutex::new(None);
        fn leaking_measurement<'a>(
            sample: &'a Sample<'a>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Measurement, String>> + Send + 'a>,
        > {
            *LEAKED.lock().expect("leaked") = sample.charge.clone();
            slow_measurement(sample)
        }
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("title admission"),
        );
        let renderer_path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &renderer_path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let outcome = qualify_with(
            state.deps(),
            &file,
            &document,
            &renderer,
            &admission,
            &tokio_util::sync::CancellationToken::new(),
            leaking_measurement,
        )
        .await;
        assert!(outcome.is_err(), "{outcome:?}");
        let stored = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        assert!(!stored.contains(q::PROBE_KEY), "no verdict was stored");
        assert_eq!(q::pending_recipes(&stored, file.size, file.mtime).len(), 1);
        assert!(admission.has_extension(), "the leaked clone still holds it");
        drop(LEAKED.lock().expect("leaked").take());
        assert!(!admission.has_extension());
        assert!(state
            .transcode
            .try_qualification_slot(tokio_util::sync::CancellationToken::new())
            .is_some());
    }

    #[tokio::test]
    async fn a_busy_reduced_recipe_remains_pending_then_executes_its_exact_output() {
        fn reduced_measurement<'a>(
            sample: &'a Sample<'a>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Measurement, String>> + Send + 'a>,
        > {
            Box::pin(async move {
                assert_eq!(sample.clock.native_raster, (3840, 2160));
                assert_eq!(sample.clock.raster, (1920, 1080));
                assert_eq!(sample.clock.rate, (24000, 1001));
                assert_eq!(sample.envelope.target_kbps(), 20_000);
                Ok(Measurement {
                    windows: Vec::new(),
                    served: Vec::new(),
                    dropped: Vec::new(),
                    refused: None,
                })
            })
        }
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("title admission"),
        );
        let path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let envelope = plurx_core::transcode::EnhancementRateEnvelope::resolve(
            20_000,
            plurx_core::transcode::EnhancementRateProvenance::ExplicitEncode,
            1920,
            1080,
            (24000, 1001),
            true,
            Default::default(),
        )
        .expect("rung envelope");
        let request = q::FelRecipeRequest::new(
            state
                .transcode
                .fel_identity(&renderer.scanner)
                .await
                .expect("backend"),
            file.size,
            file.mtime,
            envelope,
            q::FelRecipeOutput::new(0, (1920, 1080), (24000, 1001)),
        );
        assert!(state
            .store
            .request_dv_fel_variant(file.id, &request)
            .await
            .expect("request"));
        let live = state
            .transcode
            .acquire_reconstruction_slot(
                plurx_core::transcode::dv_processing::DvDestination::Profile81,
            )
            .await
            .expect("live slot");
        let cancel = tokio_util::sync::CancellationToken::new();
        assert!(matches!(
            qualify_with(
                state.deps(),
                &file,
                &document,
                &renderer,
                &admission,
                &cancel,
                reduced_measurement
            )
            .await
            .expect("busy"),
            Qualification::Busy
        ));
        let pending = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        assert_eq!(
            q::pending_recipes(&pending, file.size, file.mtime),
            vec![request.clone()]
        );
        assert!(matches!(
            q::verdict_state(Some(&pending), file.size, file.mtime, &request.identity),
            q::VerdictState::Missing
        ));
        drop(live);
        assert!(matches!(
            qualify_with(
                state.deps(),
                &file,
                &document,
                &renderer,
                &admission,
                &cancel,
                reduced_measurement
            )
            .await
            .expect("resumed exact recipe"),
            Qualification::Stored(_)
        ));
        let completed = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        assert!(q::pending_recipes(&completed, file.size, file.mtime).is_empty());
        assert!(matches!(
            q::verdict_state(Some(&completed), file.size, file.mtime, &request.identity),
            q::VerdictState::Current(_)
        ));
    }

    #[tokio::test]
    async fn native_prewarm_drains_other_local_recipes_after_its_receipt() {
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("ordinary slot"),
        );
        let path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let backend = state
            .transcode
            .fel_identity(&renderer.scanner)
            .await
            .expect("backend");
        let parsed = serde_json::from_str(&document).expect("probe");
        let native = default_native_request(
            &file,
            &parsed,
            Clock::from_document(&parsed).expect("clock"),
            backend.clone(),
        )
        .expect("native recipe");
        let window = q::WindowScore {
            start_ms: 1_000,
            served_mean: 1.0,
            served_p99: 2.0,
            dropped_mean: 2.0,
            dropped_p99: 2.0,
            samples: 3,
        };
        let verdict = q::FelVerdict::from_windows(
            native.identity.clone(),
            file.size,
            file.mtime,
            1,
            vec![window; q::WINDOWS],
            &mut [1.0; 3],
            &mut [2.0; 3],
        )
        .expect("native receipt");
        assert!(verdict.admitted);
        assert!(state
            .store
            .put_dv_fel_verdict(
                file.id,
                file.size,
                file.mtime,
                &serde_json::to_value(q::FelRecipeVerdict {
                    request: native.clone(),
                    verdict,
                    encoder: Some(q::EncoderClass {
                        family: "Vaapi".into(),
                        gpu: "0x1002:0x15bf".into(),
                        driver: "Mesa 26.0".into(),
                        ffmpeg: "FFmpeg 8.0".into(),
                    }),
                })
                .expect("receipt JSON"),
            )
            .await
            .expect("store native receipt"));
        let envelope = plurx_core::transcode::EnhancementRateEnvelope::resolve(
            20_000,
            plurx_core::transcode::EnhancementRateProvenance::ExplicitEncode,
            1920,
            1080,
            (24000, 1001),
            true,
            Default::default(),
        )
        .expect("other rendition envelope");
        let other = q::FelRecipeRequest::new(
            backend,
            file.size,
            file.mtime,
            envelope,
            q::FelRecipeOutput::new(0, (1920, 1080), (24000, 1001)),
        );
        assert!(state
            .store
            .request_dv_fel_variant(file.id, &other)
            .await
            .expect("other request"));
        let outcome = qualify_with_mode(
            state.deps(),
            &file,
            &document,
            &renderer,
            &admission,
            &tokio_util::sync::CancellationToken::new(),
            slow_measurement,
            (
                None,
                MaintenanceRecipe::Native(Some(native.identity.as_str())),
            ),
            None,
        )
        .await
        .expect("ordinary turn with native receipt");
        assert!(matches!(outcome, Qualification::Stored(_)));
        let result = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("source");
        assert!(q::pending_recipes(&result, file.size, file.mtime).is_empty());
        assert!(matches!(
            q::verdict_state(Some(&result), file.size, file.mtime, &other.identity),
            q::VerdictState::Current(_)
        ));
    }

    /// File 5420, 2026-12-20: its reopen was queued under one reconstruction
    /// and claimed after a deploy to the next. Held to the queued recipe the
    /// turn ended with nothing stored or pending, and the title settled with
    /// no verdict. The reopen names no recipe, so its node measures its own.
    #[tokio::test]
    async fn a_reopen_queued_before_a_recipe_change_measures_the_current_recipe() {
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("ordinary slot"),
        );
        let path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let native = |backend: String| {
            let parsed = serde_json::from_str(&document).expect("probe");
            let clock = Clock::from_document(&parsed).expect("clock");
            default_native_request(&file, &parsed, clock, backend).expect("native recipe")
        };
        let queued = native("e".repeat(64));
        let current = native(
            state
                .transcode
                .fel_identity(&renderer.scanner)
                .await
                .expect("backend"),
        );
        assert_ne!(queued.identity, current.identity);
        let cancel = tokio_util::sync::CancellationToken::new();
        let turn = |recipe| {
            qualify_with_mode(
                state.deps(),
                &file,
                &document,
                &renderer,
                &admission,
                &cancel,
                slow_measurement,
                (None, recipe),
                None,
            )
        };
        let stored = || async {
            state
                .store
                .get_file_probe_json(file.id)
                .await
                .expect("probe")
                .expect("probe")
        };
        // A viewer's head is for one exact recipe and still refuses another.
        assert!(
            turn(MaintenanceRecipe::Native(Some(queued.identity.as_str())))
                .await
                .is_err()
        );
        assert!(q::pending_recipes(&stored().await, file.size, file.mtime).is_empty());
        assert!(matches!(
            turn(MaintenanceRecipe::Native(None)).await,
            Ok(Qualification::Stored(_))
        ));
        assert!(matches!(
            q::verdict_state(
                Some(&stored().await),
                file.size,
                file.mtime,
                &current.identity
            ),
            q::VerdictState::Current(_)
        ));
    }

    #[tokio::test]
    async fn foreign_pending_recipe_does_not_block_current_background_qualification() {
        fn native_measurement<'a>(
            sample: &'a Sample<'a>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Measurement, String>> + Send + 'a>,
        > {
            Box::pin(async move {
                assert_eq!(sample.clock.raster, (3840, 2160));
                assert_eq!(sample.clock.rate, (24000, 1001));
                Ok(Measurement {
                    windows: Vec::new(),
                    served: Vec::new(),
                    dropped: Vec::new(),
                    refused: None,
                })
            })
        }
        let dir = crate::test_tempdir().expect("scratch");
        let (state, file, document) = qualification_fixture(dir.path()).await;
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("title admission"),
        );
        let path = dir.path().join("renderer");
        let renderer = Renderer {
            scanner: "a".repeat(64),
            path: &path,
            tools: None,
            env: Vec::new(),
            decode: RendererDecode::Gpu,
        };
        let envelope = plurx_core::transcode::EnhancementRateEnvelope::resolve(
            20_000,
            plurx_core::transcode::EnhancementRateProvenance::ExplicitEncode,
            3840,
            2160,
            (24, 1),
            true,
            Default::default(),
        )
        .expect("private requested envelope");
        let request = q::FelRecipeRequest::new(
            "f".repeat(64),
            file.size,
            file.mtime,
            envelope,
            q::FelRecipeOutput::new(0, (3840, 2160), (24, 1)),
        );
        assert_ne!(
            request.backend_identity,
            state
                .transcode
                .fel_identity(&renderer.scanner)
                .await
                .expect("local backend")
        );
        assert!(state
            .store
            .request_dv_fel_variant(file.id, &request)
            .await
            .expect("durable request"));
        let cancel = tokio_util::sync::CancellationToken::new();
        let live = qualify_with_mode(
            state.deps(),
            &file,
            &document,
            &renderer,
            &admission,
            &cancel,
            slow_measurement,
            (
                Some(std::slice::from_ref(&request.identity)),
                MaintenanceRecipe::PendingOrNative,
            ),
            None,
        )
        .await
        .expect("foreign live recipe is not due");
        assert!(matches!(live, Qualification::NotDue));

        let background = qualify_with(
            state.deps(),
            &file,
            &document,
            &renderer,
            &admission,
            &cancel,
            native_measurement,
        )
        .await
        .expect("background qualification uses this node's native recipe");
        assert!(matches!(background, Qualification::Stored(_)));

        let stored = state
            .store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        assert_eq!(
            q::pending_recipes(&stored, file.size, file.mtime),
            vec![request.clone()]
        );
        assert!(matches!(
            q::verdict_state(Some(&stored), file.size, file.mtime, &request.identity),
            q::VerdictState::Missing
        ));
    }

    async fn broker_measurement(
        sample: &Sample<'_>,
        stage: &mut QualificationStage,
    ) -> Result<Measurement, String> {
        let pictures = render_owned(
            sample,
            sample.clock.window_at(0)?,
            "fel",
            FEL_RGB48_EXPORT,
            sample.runtime_cache,
            None,
            stage,
        )
        .await
        .map_err(|error| format!("{error:?}"))?;
        if pictures.len() != q::WINDOW_FRAMES as usize {
            return Err("fixture output picture lost".into());
        }
        Ok(Measurement {
            windows: Vec::new(),
            served: Vec::new(),
            dropped: Vec::new(),
            refused: None,
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn qualification_broker_pauses_pipe_partners_and_reaps_before_close() {
        use plurx_core::process::bounded::{
            pausable, source_group_quiescent as verified_group, SourcePauseController,
            SourcePausePhase,
        };
        use std::os::unix::fs::PermissionsExt;
        const ISOLATED_ROOT: &str = "PLURX_FEL_BROKER_FIXTURE_ROOT";
        const FIXTURE_FFMPEG: &str = "PLURX_FEL_BROKER_FIXTURE_FFMPEG";
        let Some(root) = std::env::var_os(ISOLATED_ROOT) else {
            // Reader roots are immutable process state. Configure production
            // registration only inside this isolated test image.
            let root = crate::test_tempdir().expect("isolated source-broker root");
            let ffmpeg = crate::ffmpeg::EncodedExecutable::capture_program(
                &plurx_core::testfixtures::ffmpeg(),
            )
            .await
            .expect("capture actual fixture FFmpeg");
            assert!(
                ffmpeg.path.is_absolute(),
                "fixture FFmpeg must be resolved before isolation"
            );
            let mut command =
                tokio::process::Command::new(std::env::current_exe().expect("test image"));
            command.args([
                "--exact",
                "source_probe::fel_qualification::tests::qualification_broker_pauses_pipe_partners_and_reaps_before_close",
                "--nocapture",
            ]).env_clear().env(ISOLATED_ROOT, root.path()).env(FIXTURE_FFMPEG, &ffmpeg.path).current_dir(root.path());
            for name in ["TMPDIR", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"] {
                if let Some(value) = std::env::var_os(name) {
                    command.env(name, value);
                }
            }
            let output = plurx_core::process::source_lifetime::mediated(
                plurx_core::process::bounded::output_command_inherited_env(
                    &mut command,
                    Duration::from_secs(45),
                    64 * 1024,
                    ChildWork::background("isolated FEL broker fixture"),
                ),
            )
            .await
            .expect("bounded isolated source-broker test");
            assert!(
                output.status.success(),
                "isolated source-broker fixture failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        let fixture_root = std::path::PathBuf::from(root)
            .canonicalize()
            .expect("isolated root");
        let ffmpeg = std::path::PathBuf::from(
            std::env::var_os(FIXTURE_FFMPEG).expect("isolated actual FFmpeg path"),
        );
        assert!(ffmpeg.is_absolute());
        let tools = [
            fixture_root.clone(),
            ffmpeg.parent().expect("FFmpeg tool directory").to_owned(),
        ];
        let mut config = plurx_core::config::Config::default();
        config.storage.data_dir = fixture_root.clone();
        let dirs = crate::dirs::Dirs {
            artwork: fixture_root.join("artwork"),
            transcode: fixture_root.join("transcode"),
            cache: fixture_root.join("cache"),
            subs: fixture_root.join("subs"),
            runtime_cache: fixture_root.join("runtime"),
            renditions: fixture_root.join("renditions"),
        };
        let (owned, tools) =
            crate::source_custody::daemon_access_root_paths(&config, &dirs, &tools);
        for path in &owned {
            std::fs::create_dir_all(path).expect("private startup-owned directory");
        }
        plurx_core::process::source_lifetime::set_daemon_roots(&owned, &tools)
            .expect("isolated immutable reader and script roots");
        for cancelled in [false, true] {
            let dir = tempfile::Builder::new()
                .prefix("broker-")
                .tempdir_in(&fixture_root)
                .expect("create source-broker fixture");
            let helper = dir.path().join("helper.py");
            let consumer = dir.path().join("consumer.py");
            std::fs::write(
                &helper,
                r#"#!/usr/bin/python3
import os, sys, time, urllib.request, subprocess
from pathlib import Path
root=Path(os.environ['FIXTURE_ROOT'])
try:
    os.fstat(3)
except OSError:
    pass
else:
    raise RuntimeError('original source FD3 was inherited')
assert sys.argv[1].startswith('http://127.0.0.1:')
(root/'helper.pid').write_text(str(os.getpid()))
if os.environ['FIXTURE_CANCELLED']=='true':
    descendant=subprocess.Popen(['/bin/sleep', '30'])
    (root/'descendant.pid').write_text(str(descendant.pid))
while not (root/'finish').exists():
    request=urllib.request.Request(sys.argv[1], headers={'Range':'bytes=0-13'})
    assert urllib.request.urlopen(request).read()==b'fixture source'
    with (root/'reads').open('ab') as log: log.write(b'x')
    time.sleep(.02)
for _ in range(int(sys.argv[4])):
    remaining=memoryview(bytes(64*64*6))
    while remaining:
        written=os.write(5, remaining)
        assert written>0
        remaining=remaining[written:]
"#,
            )
            .expect("write synthetic source helper");
            std::fs::write(
                &consumer,
                r#"#!/usr/bin/python3
import os, sys
from pathlib import Path
(Path(os.environ['FIXTURE_ROOT'])/'consumer.pid').write_text(str(os.getpid()))
while True:
    data=os.read(0, 4096)
    if not data: break
    os.write(1, data)
"#,
            )
            .expect("write synthetic pipe consumer");
            for path in [&helper, &consumer] {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
                    .expect("make synthetic child executable");
            }
            // Consumer inherits the fixture variable through its script literal,
            // rather than process-global environment mutation.
            let script = std::fs::read_to_string(&consumer)
                .expect("read consumer template")
                .replace(
                    "os.environ['FIXTURE_ROOT']",
                    &format!("{:?}", dir.path().to_string_lossy()),
                );
            std::fs::write(&consumer, script).expect("bind consumer fixture path");
            let controller = SourcePauseController::new_slot_gated(Duration::from_secs(10));
            let worker_controller = controller.clone();
            let cancel = tokio_util::sync::CancellationToken::new();
            let worker_cancel = cancel.clone();
            let root = dir.path().to_path_buf();
            let (send, recv) = tokio::sync::oneshot::channel();
            let mut task = tokio::spawn(async move {
                pausable(worker_controller, async move {
                    let (input, source) =
                        crate::source_input::SourceInput::qualification_fixture(b"fixture source")
                            .await;
                    let url = input.url().to_owned();
                    send.send(url.clone()).expect("send fixture broker URL");
                    let sample = Sample {
                        source: &source,
                        clock: Clock {
                            video_index: 0,
                            raster: (64, 64),
                            native_raster: (64, 64),
                            rate: (24, 1),
                            origin: (0, 1),
                            enhancement_index: None,
                        },
                        duration_ms: 2000,
                        envelope: plurx_core::transcode::EnhancementRateEnvelope::resolve(
                            20_000,
                            plurx_core::transcode::EnhancementRateProvenance::ExplicitEncode,
                            64,
                            64,
                            (24, 1),
                            true,
                            Default::default(),
                        )
                        .expect("resolve fixture video envelope"),
                        encoder: plurx_core::transcode::Encoder::Vaapi,
                        vaapi_hdr_policy: Some(
                            plurx_core::transcode::VaapiHdrPolicy::MesaRadeonsiVbaq,
                        ),
                        renderer: &helper,
                        renderer_env: vec![
                            ("FIXTURE_ROOT".into(), root.clone().into_os_string()),
                            ("FIXTURE_CANCELLED".into(), cancelled.to_string().into()),
                        ],
                        ffmpeg: consumer.to_string_lossy().into_owned(),
                        runtime_cache: &root,
                        decode: RendererDecode::Software,
                        cancel: worker_cancel,
                        charge: None,
                    };
                    let mut stage = QualificationStage::new(Some(input));
                    let measured = broker_measurement(&sample, &mut stage).await;
                    stage.close_and_wait().await;
                    measured
                })
                .await
            });
            let url = recv.await.expect("receive fixture broker URL");
            let diagnostics = || {
                format!(
                    "helper_pid={} reads={} consumer_pid={} helper_stderr={}",
                    dir.path().join("helper.pid").exists(),
                    dir.path().join("reads").exists(),
                    dir.path().join("consumer.pid").exists(),
                    std::fs::read_to_string(dir.path().join("fel-pq-ccm001-rgb48-v1.log"))
                        .unwrap_or_else(|error| format!("unavailable: {error}")),
                )
            };
            let started = tokio::time::timeout(Duration::from_secs(5), async {
                while !dir.path().join("reads").exists()
                    || !dir.path().join("consumer.pid").exists()
                {
                    if task.is_finished() {
                        let result = (&mut task).await.map(|result| result.map(|_| ()));
                        panic!(
                            "source-broker setup exited early: {result:?}; {}",
                            diagnostics()
                        );
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            if started.is_err() {
                cancel.cancel();
                let result = tokio::time::timeout(Duration::from_secs(5), &mut task)
                    .await
                    .map(|joined| joined.map(|result| result.map(|_| ())));
                panic!(
                    "source-broker children did not start; cleanup={result:?}; {}",
                    diagnostics()
                );
            }
            let pid: i32 = std::fs::read_to_string(dir.path().join("helper.pid"))
                .expect("read helper PID")
                .parse()
                .expect("parse helper PID");
            let consumer_pid: i32 = std::fs::read_to_string(dir.path().join("consumer.pid"))
                .expect("read consumer PID")
                .parse()
                .expect("parse consumer PID");
            assert_eq!(unsafe { libc::getpgid(consumer_pid) }, pid);
            let revision = controller.request_pause();
            tokio::time::timeout(Duration::from_secs(5), async {
                while controller.observation().phase != SourcePausePhase::Paused {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("await verified whole-group pause");
            // This is the exact phase the store owner requires before releasing
            // its source reservation. Both physical pipe partners are stopped.
            assert!(verified_group(pid, true)
                .await
                .expect("verify every pipe-partner thread stopped"));
            let reads = std::fs::metadata(dir.path().join("reads"))
                .expect("stat progress before pause hold")
                .len();
            tokio::time::sleep(Duration::from_millis(150)).await;
            assert_eq!(
                std::fs::metadata(dir.path().join("reads"))
                    .expect("stat progress during pause hold")
                    .len(),
                reads
            );
            if cancelled {
                cancel.cancel();
            } else {
                std::fs::write(dir.path().join("finish"), b"finish")
                    .expect("release synthetic renderer");
                assert!(controller.resume(revision));
            }
            let result = tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .expect("bound cooperative cleanup")
                .expect("join synthetic measurement task");
            assert_eq!(
                result.is_err(),
                cancelled,
                "unexpected measurement error: {:?}",
                result.as_ref().err()
            );
            assert!(
                !Path::new(&format!("/proc/{pid}")).exists(),
                "leader reaped before completion"
            );
            assert!(
                !Path::new(&format!("/proc/{consumer_pid}")).exists(),
                "consumer reaped before completion"
            );
            assert!(
                verified_group(pid, false)
                    .await
                    .expect("verify no surviving descendant reader"),
                "descendants dead before bridge close"
            );
            assert!(
                reqwest::Client::new().head(url).send().await.is_err(),
                "bridge joined and closed before result"
            );
        }

        // The derived-window decoder must use the actual media tool and the
        // generated file's pinned descriptor, with its own prepared manifest.
        let encoded = fixture_root.join("served-window.mp4");
        plurx_core::testfixtures::run(
            std::process::Command::new(&ffmpeg)
                .args([
                    "-hide_banner",
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=white:s=64x64:r=24",
                    "-frames:v",
                    "48",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-threads",
                    "1",
                    "-pix_fmt",
                    "yuv420p",
                    "-y",
                ])
                .arg(&encoded),
        );
        let (input, source) =
            crate::source_input::SourceInput::qualification_fixture(b"fixture source").await;
        let charge: Arc<dyn std::any::Any + Send + Sync> = Arc::new(());
        let sample = Sample {
            source: &source,
            clock: Clock {
                video_index: 0,
                raster: (64, 64),
                native_raster: (64, 64),
                rate: (24, 1),
                origin: (0, 1),
                enhancement_index: None,
            },
            duration_ms: 2_000,
            envelope: plurx_core::transcode::EnhancementRateEnvelope::resolve(
                20_000,
                plurx_core::transcode::EnhancementRateProvenance::ExplicitEncode,
                64,
                64,
                (24, 1),
                true,
                Default::default(),
            )
            .expect("derived decoder fixture envelope"),
            encoder: plurx_core::transcode::Encoder::Vaapi,
            vaapi_hdr_policy: Some(plurx_core::transcode::VaapiHdrPolicy::MesaRadeonsiVbaq),
            renderer: &ffmpeg,
            renderer_env: Vec::new(),
            ffmpeg: ffmpeg.to_str().expect("FFmpeg executable path").to_owned(),
            runtime_cache: &fixture_root,
            decode: RendererDecode::Software,
            cancel: tokio_util::sync::CancellationToken::new(),
            charge: Some(Arc::clone(&charge)),
        };
        // The production stage must hand the measurement's charge to its
        // group: while it runs, the group holds a third clone (beside this
        // test's and the sample's); once it closes, that clone is gone.
        let decoding = decode(&sample, &encoded);
        tokio::pin!(decoding);
        let mut charged = false;
        let pictures = loop {
            tokio::select! {
                pictures = &mut decoding => break pictures,
                () = tokio::time::sleep(Duration::from_millis(1)) => {
                    charged |= Arc::strong_count(&charge) > 2;
                }
            }
        };
        assert!(
            charged,
            "the decode stage's group carried the measurement charge"
        );
        assert_eq!(
            Arc::strong_count(&charge),
            2,
            "the closed stage let its clone go"
        );
        input
            .close_and_wait()
            .await
            .expect("close derived decoder fixture source bridge");
        assert_eq!(
            pictures
                .expect("decode actual generated window through held FD6")
                .len(),
            48
        );
    }

    #[tokio::test]
    async fn qualification_stage_drop_reaps_group_and_closes_held_broker() {
        use plurx_core::process::bounded::{pausable, SourcePauseController, SourcePausePhase};
        let controller = SourcePauseController::new(Duration::from_secs(5));
        pausable(controller.clone(), async {
            let (input, _source) =
                crate::source_input::SourceInput::qualification_fixture(b"fixture source").await;
            let url = input.url().to_owned();
            let mut command = tokio::process::Command::new("/bin/sh");
            command
                .args(["-c", "sleep 30 & wait"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let group = child_group::Group::start(
                &mut command,
                &tokio_util::sync::CancellationToken::new(),
                ChildWork::background("qualification abandoned group fixture"),
            )
            .await
            .expect("start owned group");
            let mut stage = QualificationStage::new(Some(input));
            stage.group = Some(group);
            let (_, id, _) = stage.group.as_mut().expect("stage owns group").parts();
            assert!(reqwest::Client::new()
                .head(&url)
                .send()
                .await
                .expect("owned broker is open")
                .status()
                .is_success());
            drop(stage);
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if !Path::new(&format!("/proc/{id}")).exists()
                        && reqwest::Client::new().head(&url).send().await.is_err()
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("abandoned stage joins group and closes broker");
            controller.request_pause();
            assert_eq!(
                controller.observation().phase,
                SourcePausePhase::Paused,
                "no child pause guard survives physical cleanup"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn qualification_partial_partner_spawn_retains_group_until_reap() {
        use plurx_core::process::bounded::{
            pausable, source_group_quiescent as verified_group, SourcePauseController,
            SourcePausePhase,
        };
        for early_exit in [false, true] {
            let controller = SourcePauseController::new(Duration::from_secs(5));
            pausable(controller.clone(), async {
                let (input, _source) =
                    crate::source_input::SourceInput::qualification_fixture(b"fixture source")
                        .await;
                let url = input.url().to_owned();
                let mut command = tokio::process::Command::new("/bin/sh");
                command
                    .args(["-c", if early_exit { "exit 0" } else { "sleep 30" }])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                let mut group = child_group::Group::start(
                    &mut command,
                    &tokio_util::sync::CancellationToken::new(),
                    ChildWork::background("qualification partial spawn fixture"),
                )
                .await
                .expect("create partial-spawn group");
                let (_, id, _) = group.parts();
                if early_exit {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let mut missing = tokio::process::Command::new("/missing-qualification-consumer");
                assert!(group
                    .add(
                        &mut missing,
                        ChildWork::background("qualification missing pipe partner")
                    )
                    .is_err());
                assert!(
                    reqwest::Client::new()
                        .head(&url)
                        .send()
                        .await
                        .expect("bridge remains served until group teardown")
                        .status()
                        .is_success(),
                    "bridge retained during partial-spawn cleanup"
                );
                group.close().await;
                assert!(verified_group(id, false)
                    .await
                    .expect("verify partial-spawn group physically dead"));
                assert!(!Path::new(&format!("/proc/{id}")).exists());
                controller.request_pause();
                assert_eq!(
                    controller.observation().phase,
                    SourcePausePhase::Paused,
                    "guard released only after reap"
                );
                input
                    .close_and_wait()
                    .await
                    .expect("join and close partial-spawn bridge");
                assert!(reqwest::Client::new().head(url).send().await.is_err());
            })
            .await;
        }
    }
}
