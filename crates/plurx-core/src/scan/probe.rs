//! Media inspection via `ffprobe`.
//!
//! ffprobe-as-subprocess is the pragmatic ground truth every shipping media
//! server uses (ARCHITECTURE §4): it reliably reports codec profiles, bit
//! depth, HDR transfer characteristics, audio layouts, and subtitle streams
//! across every container. The raw JSON is retained verbatim so the Phase 2
//! decision engine can consult fields we don't model yet.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::domain::{
    normalize_source_spelling, AudioStream, DolbyVisionFacts, ProbeResult, SubtitleStream,
};
use crate::error::ProbeError;

mod dv_sample;
mod input;
pub(crate) use dv_sample::file_in_band_projection;
pub use dv_sample::PACKET_SAMPLE_FIELD;
pub use input::{probe_input_provider, with_probe_inputs, ProbeInput, ProbeInputProvider};

fn ffprobe_bin() -> String {
    crate::process::media_tool_bin("ffprobe", std::env::var("PLURX_FFPROBE").ok())
}

/// Whether this node's FFprobe runs at all: a fresh `-version`, never
/// answered from a cache. The frame walks ask it after a page in which every
/// read was refused, to tell refusals that are verdicts on those files from a
/// reader that cannot read anything.
pub async fn self_check() -> bool {
    match crate::process::bounded::output(
        ffprobe_bin(),
        &["-version"],
        REPORTER_PROBE_TIMEOUT,
        REPORTER_PROBE_MAX_BYTES as usize,
        crate::process::ChildWork::background("ffprobe self-check"),
    )
    .await
    {
        Ok(output) => {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .any(|line| !line.trim().is_empty())
        }
        Err(_) => false,
    }
}

/// Exact parser/reporter identity used by portable leaf work.
///
/// The version names what a probe *concludes*, not only which FFprobe ran:
/// v2 classifies a stream whose transfer the container left unsignalled from
/// its first decoded frame, so a v1 worker would publish an SDR verdict a v2
/// scanner no longer reaches for the same bytes. v3 promotes a stream with no
/// Dolby Vision record but a verified RPU packet sample (`dv_sample`), so a
/// v2 worker would publish HDR10 where v3 concludes Dolby Vision. v4 reads the
/// Dolby Vision of a separate enhancement track. Complete-title acquisition
/// versions its own job/scanner contract and does not change these conclusions.
pub async fn pipeline_digest() -> Option<String> {
    use sha2::{Digest, Sha256};
    let reporter = reporter_identity_of(&ffprobe_bin()).await?;
    Some(hex::encode(Sha256::digest(format!(
        "leaf-probe-v4:{reporter}"
    ))))
}

/// A scan probe may read a large media file across a cold NAS mount. This is a
/// hang ceiling, not a healthy-probe latency target.
const SCAN_PROBE_TIMEOUT: Duration = Duration::from_secs(60);
/// Sixteen times the largest observed streams-and-chapters document, while
/// still keeping a flooding child bounded.
const SCAN_PROBE_MAX_BYTES: usize = 16 * 1024 * 1024;
const FRAME_LUMINANCE_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const FRAME_LUMINANCE_PROBE_MAX_BYTES: usize = 256 * 1024;

struct ProbeInvocation {
    program: OsString,
    args: Vec<OsString>,
    wall_time: Duration,
    reporter: Option<String>,
    #[cfg(test)]
    synthetic_stdout: Option<Vec<u8>>,
}

fn probe_invocation(path: &Path) -> ProbeInvocation {
    #[cfg(test)]
    if let Some(invocation) = tests::fixture_invocation(path) {
        return invocation;
    }

    let program = ffprobe_bin();
    ProbeInvocation {
        program: program.clone().into(),
        args: vec![
            "-v".into(),
            "error".into(),
            "-print_format".into(),
            "json".into(),
            "-show_format".into(),
            "-show_streams".into(),
            // Chapters ride along here because the alternative is probing for
            // them when someone presses Play — a second ffprobe of a
            // NAS-mounted file on the click-to-first-frame path, paid every
            // single time, for data that cannot change between scans. A file
            // with no chapters still reports `"chapters": []`, so the key's
            // *presence* is what tells a current probe from one taken before
            // this landed (see `markers_for` in plurxd).
            "-show_chapters".into(),
            path.as_os_str().to_owned(),
        ],
        wall_time: SCAN_PROBE_TIMEOUT,
        reporter: Some(program),
        #[cfg(test)]
        synthetic_stdout: None,
    }
}

/// The field a probe document carries to name the FFprobe build that wrote
/// it. A document without one was written by a build that did not stamp, so
/// the reporter is unknown — which is a distinct value from any known build,
/// never a wildcard that matches one.
pub const REPORTER_FIELD: &str = "plurx_probe_reporter";

/// Every field the application grafts onto a stored FFprobe document after
/// the scan (parameter-set census, content encoding, Dolby Vision title and
/// FEL facts, pending FEL requests and variants, the reporter stamp) is named
/// under this prefix, at the document root, and FFprobe itself never emits a
/// key that starts with it. A key is an application field by its name, so a
/// new graft is excluded from the source-identity comparison without anyone
/// having to list it.
///
/// Two rules follow, for whoever adds a graft. Write it at the root under
/// this prefix (`store_probe_writes_stay_in_the_application_namespace`
/// checks the store's literal paths). And never graft a fact that identifies
/// the source bytes here: the comparison ignores this namespace by design,
/// so such a fact belongs among the FFprobe measurements it compares.
pub const APPLICATION_FIELD_PREFIX: &str = "plurx_";

/// Whether a root key of a stored probe is application metadata rather than
/// an FFprobe measurement of the source. The reporter stamp is application
/// metadata too, but the comparison reads it to tell two builds apart, so it
/// is the one application field a comparison keeps.
pub fn is_application_graft(key: &str) -> bool {
    key.starts_with(APPLICATION_FIELD_PREFIX) && key != REPORTER_FIELD
}

/// A reporter name longer than this is truncated. The string comes from an
/// external executable and is stored on every file row.
const REPORTER_MAX_CHARS: usize = 160;

/// A capability probe, not a media read: it either answers at once or it is
/// not going to.
const REPORTER_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// `ffprobe -version` prints a few hundred bytes. This is a runaway guard.
const REPORTER_PROBE_MAX_BYTES: u64 = 64 * 1024;

type ReporterCache = std::sync::OnceLock<
    tokio::sync::Mutex<std::collections::HashMap<String, Option<&'static str>>>,
>;
static REPORTERS: ReporterCache = std::sync::OnceLock::new();

/// How one FFprobe build names itself, probed once per executable.
///
/// Two builds describe the same bytes differently — they add derived labels,
/// drop container tags, and estimate durations and bitrates to different
/// precision — so a document is only comparable field-for-field with another
/// the same build produced. Recording which build spoke is what makes that
/// answerable instead of guessed.
///
/// The executable is a parameter rather than this module's own default
/// because the daemon resolves its FFprobe differently (a bundled binary
/// beside the server takes precedence there). A stamp that named a build the
/// document did not come from would be worse than no stamp at all: the
/// comparison would call two reporters one.
pub async fn reporter_identity_of(bin: &str) -> Option<&'static str> {
    // Keyed by the executable's object version, not by its path: an in-place
    // upgrade of FFprobe would otherwise keep stamping fresh documents with
    // the name of the build that was replaced, which is worse than not
    // stamping at all — it would call two reporters one.
    let key = format!("{bin}\0{}", executable_version(bin));
    {
        let cache = REPORTERS.get_or_init(Default::default).lock().await;
        if let Some(known) = cache.get(&key) {
            return *known;
        }
    }
    // Probed with the lock released: this runs on the click-to-play path, and
    // a stalled executable on a hung mount must not queue every other probe
    // and scan in the process behind it.
    let identity = probe_reporter_identity(bin).await;
    // One leak per distinct FFprobe build, of which a process sees one or two.
    // It buys every caller a plain `&'static str` with no clone.
    let identity = identity.map(|name| &*Box::leak(name.into_boxed_str()));
    if identity.is_some() {
        // A failure is never cached. It is nearly always transient or fatal
        // in a way that spawning again reports immediately, and remembering
        // it would leave documents unstamped for the life of the process.
        REPORTERS
            .get_or_init(Default::default)
            .lock()
            .await
            .insert(key, identity);
    }
    identity
}

/// What this process has already read for `bin`, without reading it now.
///
/// An advisory readout must not spawn a subprocess to answer a question about
/// what this node has been doing: a node that has probed nothing has nothing
/// to report, and saying so is the honest answer. The outer `None` means
/// nothing has been probed yet; the inner one means the probe was taken and
/// the executable could not name itself.
pub async fn known_reporter_identity_of(bin: &str) -> Option<Option<&'static str>> {
    let key = format!("{bin}\0{}", executable_version(bin));
    REPORTERS.get()?.lock().await.get(&key).copied()
}

/// Enough of an executable to notice it was replaced. A name resolved through
/// `PATH` has no metadata to read and reports as unresolved, which simply
/// means its identity is cached for the life of the process.
fn executable_version(bin: &str) -> String {
    let Ok(metadata) = std::fs::metadata(bin) else {
        return "unresolved".to_owned();
    };
    let modified = metadata
        .modified()
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| since.as_nanos())
        .unwrap_or_default();
    format!("{}:{modified}", metadata.len())
}

/// `ffprobe -version` is a subprocess on the interactive session-start path,
/// so it is bounded exactly like every other capability probe this server
/// spawns: a deadline, a read bound, and a child that dies with its future.
async fn probe_reporter_identity(bin: &str) -> Option<String> {
    #[cfg(target_os = "linux")]
    if crate::process::bounded::original_keeper()
        .is_some_and(|keeper| keeper.requires_group_quiescence())
    {
        let mut command = tokio::process::Command::new(bin);
        command.arg("-version");
        // Reporter identity must use the same executable environment as its
        // existing caller. The original admitted scope owns the complete group.
        let output = crate::process::bounded::output_command_inherited_env(
            &mut command,
            REPORTER_PROBE_TIMEOUT,
            REPORTER_PROBE_MAX_BYTES as usize,
            crate::process::ChildWork::background("ffprobe version check"),
        )
        .await
        .ok()?;
        return reporter_name(std::str::from_utf8(&output.stdout).ok()?);
    }

    use tokio::io::AsyncReadExt;
    let mut command = tokio::process::Command::new(bin);
    command
        .arg("-version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = crate::process::spawn_job_reaped(
        &mut command,
        crate::process::ChildWork::realtime("ffprobe version check"),
    )
    .ok()?;
    let mut stdout = child.take_stdout()?;
    let mut text = String::new();
    let read = tokio::time::timeout(
        REPORTER_PROBE_TIMEOUT,
        (&mut stdout)
            .take(REPORTER_PROBE_MAX_BYTES)
            .read_to_string(&mut text),
    )
    .await;
    // Whatever it had to say has been said or has run out of time. Nothing
    // here waits on a pipe this function stopped reading.
    let _ = tokio::time::timeout(REPORTER_PROBE_TIMEOUT, child.kill()).await;
    read.ok()?.ok()?;
    reporter_name(&text)
}

fn reporter_name(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().take(REPORTER_MAX_CHARS).collect::<String>())
}

/// Record which FFprobe build produced this document.
pub fn stamp_reporter(document: &mut Value, reporter: &str) {
    if let Some(fields) = document.as_object_mut() {
        fields.insert(
            REPORTER_FIELD.to_owned(),
            Value::String(reporter.chars().take(REPORTER_MAX_CHARS).collect()),
        );
    }
}

/// Which FFprobe build produced this document, if it says.
pub fn reporter_of(document: &Value) -> Option<&str> {
    document.get(REPORTER_FIELD).and_then(Value::as_str)
}

/// Distill ffprobe's stderr into one line for the scan report. ffprobe prefixes
/// most complaints with the input path, which the report already prints, so the
/// last non-empty line's text after the final `: ` is the useful part.
fn probe_failure_reason(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let last = text
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or_default();
    if last.is_empty() {
        return "ffprobe gave no reason".to_owned();
    }
    // "…/file.mkv: Permission denied" → "Permission denied", but a line with no
    // path prefix is kept whole.
    match last.rsplit_once(": ") {
        Some((_, reason)) if !reason.is_empty() => reason.to_owned(),
        _ => last.to_owned(),
    }
}

/// Probe a file. Returns a best-effort [`ProbeResult`]; unreadable/duration-less
/// files still yield a result (with `None` fields) rather than an error, so a
/// weird file doesn't abort a scan. Errors are reserved for ffprobe being
/// missing or emitting unparseable output.
pub async fn probe(path: &Path) -> Result<ProbeResult, ProbeError> {
    probe_with_threads(path, None).await
}

/// A durable probe batch reserves one CPU thread per child. Both stream and
/// first-frame inspection must use that bound; output identity is unchanged.
pub async fn probe_single_threaded(path: &Path) -> Result<ProbeResult, ProbeError> {
    probe_with_threads(path, Some(1)).await
}

async fn probe_with_threads(
    path: &Path,
    threads: Option<usize>,
) -> Result<ProbeResult, ProbeError> {
    let input = input::prepare(path).await?;
    let result = probe_with_input(path, input.location(), threads).await;
    input.finish(result).await
}

async fn probe_with_input(
    path: &Path,
    input_path: &Path,
    threads: Option<usize>,
) -> Result<ProbeResult, ProbeError> {
    // `-v error` rather than `-v quiet`: on success stderr stays empty, and on
    // failure it holds the one thing worth reporting — *why* ffprobe refused.
    // "Permission denied" and "Invalid data found" are opposite problems with
    // opposite fixes, and an exit code alone tells them apart for nobody.
    let mut invocation = probe_invocation(input_path);
    if let Some(threads) = threads {
        invocation
            .args
            .splice(0..0, ["-threads".into(), threads.to_string().into()]);
    }
    let path_display = path.display().to_string();
    #[cfg(test)]
    let synthetic_stdout = invocation.synthetic_stdout.clone();
    #[cfg(not(test))]
    let synthetic_stdout: Option<Vec<u8>> = None;
    let stdout = if let Some(stdout) = synthetic_stdout {
        stdout
    } else {
        let mut command = tokio::process::Command::new(&invocation.program);
        command.args(&invocation.args);
        let output = crate::process::bounded::output_command_captured(
            &mut command,
            invocation.wall_time,
            SCAN_PROBE_MAX_BYTES,
            crate::process::ChildWork::background("library scan media probe"),
        )
        .await
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ProbeError::Spawn(error.to_string()),
            std::io::ErrorKind::TimedOut => ProbeError::Transient {
                path: path_display.clone(),
                reason: format!("ffprobe exceeded {} s", invocation.wall_time.as_secs_f64()),
            },
            _ => ProbeError::Transient {
                path: path_display.clone(),
                reason: error.to_string(),
            },
        })?;

        // The stream read and the frame read classify an exit the same way:
        // only ffprobe's own refusal is a verdict on the file.
        if !output.status.success() {
            return Err(probe_exit_failure(
                path,
                output.status.code(),
                &output.stderr,
            ));
        }
        output.stdout
    };
    let mut json: Value = serde_json::from_slice(&stdout)
        .map_err(|e| ProbeError::Parse(format!("ffprobe json: {e}")))?;
    // The bridge is an input capability, not a catalog filename.
    if input_path != path {
        if let Some(format) = json.get_mut("format").and_then(Value::as_object_mut) {
            format.insert(
                "filename".into(),
                Value::String(path.to_string_lossy().into_owned()),
            );
        }
    }
    // Stamped before the document is retained, so a later comparison against a
    // fresh probe can tell an unchanged source from a changed reporter.
    if let Some(reporter_bin) = invocation.reporter {
        if let Some(reporter) = reporter_identity_of(&reporter_bin).await {
            stamp_reporter(&mut json, reporter);
        }
    }
    let mut result = parse_probe_json(&json);
    // HEVC, AV1 and VP9 carry their colour description in the bitstream (VUI,
    // sequence header) as well as, optionally, in the container. When the
    // container is silent some FFprobe builds report the stream transfer as
    // `unknown` even though every decoded frame is PQ or HLG, and a stream
    // read alone would catalogue the title SDR and encode it without a tone
    // map. The first frame is where that bitstream description surfaces.
    let transfer_unsignalled = transfer_left_to_bitstream(&json, &result);
    // `luminance_source` is set from the selected stream's transfer rather
    // than its display label. A Dolby Vision stream can still carry a PQ or
    // HLG base layer; `detect_hdr` intentionally labels that stream DOVI first,
    // but that label must not suppress the bounded frame observation.
    // A plain-HDR10 HEVC or AV1 stream may be HDR10+, which only its frames
    // show (`hdr10plus_left_to_frames`).
    if first_frame_wanted(transfer_unsignalled, &result) {
        // A failed frame read leaves the stream observation in place (`none`,
        // or SDR for an unsignalled transfer, or HDR10): the scan's job is the
        // stream document, and a later probe document is what earns the file
        // another look.
        if let Ok(frame) =
            probe_first_frame(input_path, threads, "library scan first-frame probe").await
        {
            if transfer_unsignalled {
                apply_frame_dynamic_range(&mut result, &json, &frame);
            }
            if result.luminance_source.as_deref() == Some("none") {
                apply_frame_luminance(&mut result, &frame);
            }
            apply_frame_hdr10plus(&mut result, &frame);
            sample_dolby_vision(&mut json, &mut result, input_path, threads, &frame).await;
        }
    }
    // Container comes from the extension — the decision engine keys on it
    // ("mkv" → remux, "mp4" → direct) and it's more reliable than ffmpeg's
    // comma-joined format_name.
    result.container = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase());
    Ok(result)
}

/// A first frame that carried an RPU on a stream with no Dolby Vision record
/// earns a bounded packet sample ([`dv_sample`]). A verified sample is
/// grafted onto the document and classified through the same
/// [`apply_sampled_dolby_vision`] a reparse of the stored document uses. A
/// failed or unverified read leaves the stream's own verdict in place.
async fn sample_dolby_vision(
    json: &mut Value,
    result: &mut ProbeResult,
    input_path: &Path,
    threads: Option<usize>,
    frame: &Value,
) {
    let Some(stream) = first_playable_video(json) else {
        return;
    };
    if !dv_sample::sample_wanted(stream, frame) {
        return;
    }
    let Ok(sample) = dv_sample::read_sample(
        ffprobe_bin(),
        input_path,
        threads,
        "library scan Dolby Vision packet sample",
    )
    .await
    else {
        return;
    };
    let Some(graft) = dv_sample::verify(stream, &sample) else {
        return;
    };
    let Some(fields) = json.as_object_mut() else {
        return;
    };
    fields.insert(PACKET_SAMPLE_FIELD.to_owned(), graft);
    result.raw_json = serde_json::to_string(json).ok();
    apply_sampled_dolby_vision(result, json);
}

/// Whether the scanner reads a stream's first frame, given the stream read's
/// classification: an unsignalled transfer, no stream luminance record, or a
/// plain-HDR10 stream that may be HDR10+. One predicate, so the catalogue
/// backfills that stand in for a rescan ask exactly the rows a scan would.
fn first_frame_wanted(transfer_unsignalled: bool, result: &ProbeResult) -> bool {
    transfer_unsignalled
        || result.luminance_source.as_deref() == Some("none")
        || hdr10plus_left_to_frames(result)
}

/// Whether a retained stream document is one a fresh scan would now give a
/// Dolby Vision packet sample to, if its first frame carried an RPU: the
/// selected video is HEVC with no Dolby Vision record, the document holds no
/// packet-sample graft, nothing already classifies it Dolby Vision, and the
/// scanner reads its first frame ([`first_frame_wanted`]). The eligibility of
/// the catalogue packet-sample backfill (E-5738724726), so it samples exactly
/// the rows a v3 scan of the same bytes would.
pub fn stored_document_may_carry_in_band_dolby_vision(probe_json: &str) -> bool {
    serde_json::from_str::<Value>(probe_json)
        .is_ok_and(|document| document_may_carry_in_band_dolby_vision(&document))
}

fn document_may_carry_in_band_dolby_vision(document: &Value) -> bool {
    let Some(stream) = first_playable_video(document) else {
        return false;
    };
    if document.get(PACKET_SAMPLE_FIELD).is_some() || !dv_sample::may_sample(stream) {
        return false;
    }
    // Catalogued before the scanner read separate layers (leaf probe v4).
    if document.get(super::dv_layers::LAYERS_FIELD).is_none()
        && super::dv_layers::playable_layers(document).is_some()
    {
        return true;
    }
    let result = parse_probe_json(document);
    result.dolby_vision.is_empty()
        && result.hdr.as_deref() != Some("dolby_vision")
        && first_frame_wanted(transfer_left_to_bitstream(document, &result), &result)
}

/// What the backfill's reads saw for one file: the scanner's first frame and,
/// when that frame carried an RPU on a stream with no record, the verified
/// packet-sample graft (`None` when the frame carried none or the sample
/// proved nothing).
#[derive(Debug, Clone, PartialEq)]
pub struct PacketSampleRead {
    pub frame: Value,
    pub graft: Option<Value>,
}

/// The scanner's first-frame read and, when that frame carries an RPU on a
/// stream with no record, its bounded packet sample, for a file already in
/// the catalogue. Both reads share one prepared input. `Ok(None)` means the
/// document is not eligible and nothing was read. `Err` means a read did not
/// happen or ffprobe refused the file ([`ProbeError::is_file_verdict`]).
pub async fn read_packet_sample(
    path: &Path,
    probe_json: &str,
    purpose: &'static str,
) -> Result<Option<PacketSampleRead>, ProbeError> {
    let Ok(document) = serde_json::from_str::<Value>(probe_json) else {
        return Ok(None);
    };
    if !document_may_carry_in_band_dolby_vision(&document) {
        return Ok(None);
    }
    let Some(stream) = first_playable_video(&document) else {
        return Ok(None);
    };
    let input = input::prepare(path).await?;
    let location = input.location().to_path_buf();
    let result = async {
        let frame = probe_first_frame(&location, Some(1), purpose).await?;
        if !dv_sample::sample_wanted(stream, &frame) {
            return Ok(Some(PacketSampleRead { frame, graft: None }));
        }
        let sample = dv_sample::read_sample(ffprobe_bin(), &location, Some(1), purpose).await?;
        let graft = dv_sample::verify(stream, &sample);
        Ok(Some(PacketSampleRead { frame, graft }))
    }
    .await;
    input.finish(result).await
}

/// What a verified packet sample makes of a retained stream document: the
/// graft to store beside the document's other grafts, and the columns a v3
/// scan of the same bytes writes. The scan applies its first frame (an
/// unsignalled transfer, missing stream luminance, HDR10+) before the
/// sample, so the promotion carries the frame's luminance too: a row the
/// frame walks have not reached yet leaves their candidate sets once it is
/// Dolby Vision, and must not lose what they would have written.
#[derive(Debug, Clone, PartialEq)]
pub struct PacketSamplePromotion {
    /// Where the graft goes: [`PACKET_SAMPLE_FIELD`], or
    /// [`super::dv_layers::LAYERS_FIELD`] for a source with separate layers.
    pub field: &'static str,
    /// The graft's JSON text.
    pub graft: String,
    pub hdr_format: String,
    pub dolby_vision: crate::domain::DolbyVisionFacts,
    pub max_cll: Option<i64>,
    pub max_fall: Option<i64>,
    pub mastering_max_luminance: Option<i64>,
    pub luminance_source: Option<String>,
}

/// Classify a retained document with its first frame and a verified sample,
/// in the scanner's order. `None` when the document is no longer eligible,
/// there is no graft, or the sample earns no promotion (a Profile 8 SDR
/// base, a graft for another stream). Then the row keeps the stream's own
/// verdict and nothing is stored, so `dv_in_band_only` is never set on a row
/// that is not Dolby Vision. This departs from a scan, which stores such a
/// graft without promoting; the walk re-reads those rows only on a new
/// pipeline digest.
pub fn promote_from_packet_sample(
    probe_json: &str,
    read: &PacketSampleRead,
) -> Option<PacketSamplePromotion> {
    let mut document = serde_json::from_str::<Value>(probe_json).ok()?;
    if !document_may_carry_in_band_dolby_vision(&document) {
        return None;
    }
    let (field, graft) = match super::dv_layers::playable_layers(&document) {
        // Its record is in the stream document already; the read supplies
        // only the first frame.
        Some(layers) => (super::dv_layers::LAYERS_FIELD, layers_graft(layers)),
        None => (PACKET_SAMPLE_FIELD, read.graft.clone()?),
    };
    let mut result = parse_probe_json(&document);
    if transfer_left_to_bitstream(&document, &result) {
        apply_frame_dynamic_range(&mut result, &document, &read.frame);
    }
    if result.luminance_source.as_deref() == Some("none") {
        apply_frame_luminance(&mut result, &read.frame);
    }
    apply_frame_hdr10plus(&mut result, &read.frame);
    let text = serde_json::to_string(&graft).ok()?;
    document.as_object_mut()?.insert(field.to_owned(), graft);
    apply_sampled_dolby_vision(&mut result, &document);
    if result.dolby_vision.is_empty() {
        return None;
    }
    Some(PacketSamplePromotion {
        field,
        graft: text,
        hdr_format: result.hdr_format?,
        dolby_vision: result.dolby_vision,
        max_cll: result.max_cll,
        max_fall: result.max_fall,
        mastering_max_luminance: result.mastering_max_luminance,
        luminance_source: result.luminance_source,
    })
}

/// Classify the selected video Dolby Vision from its verified packet sample,
/// when the stream itself declared none. The label carries the profile and,
/// from the measured base-layer transfer, what a client without Dolby Vision
/// sees; the facts carry only what the sample proved.
fn apply_sampled_dolby_vision(result: &mut ProbeResult, document: &Value) {
    if !result.dolby_vision.is_empty() {
        return;
    }
    let Some(stream) = first_playable_video(document) else {
        return;
    };
    let Some((facts, compatibility)) = dv_sample::sampled_facts(document, stream) else {
        return;
    };
    let mut label = dolby_vision_label(&facts);
    label.push_str(compatibility.unwrap_or(""));
    result.dolby_vision = facts;
    result.hdr = Some("dolby_vision".to_owned());
    result.hdr_format = Some(label);
}

/// Peak luminance read from the first decoded frame's side data — the only
/// place an HEVC stream that carries MDCV/CLL as SEI exposes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameLuminance {
    pub max_cll: Option<i64>,
    pub max_fall: Option<i64>,
    pub mastering_max_luminance: Option<i64>,
}

/// The scanner's bounded first-frame luminance read, for a file already in
/// the catalog: one frame of the first playable video, one thread, the same
/// 30 s / 256 KiB bounds and the background child class.
///
/// `Ok(None)` is an observation — the frame carries no luminance record.
/// `Err` means the read did not happen (the file could not be opened or
/// decoded, or the child did not finish), which is not the same claim.
pub async fn first_frame_luminance(
    path: &Path,
    purpose: &'static str,
) -> Result<Option<FrameLuminance>, ProbeError> {
    let document = first_frame_document(path, purpose).await?;
    Ok(frame_luminance_from(&document))
}

/// What the first frame says about a catalogued file whose stream document
/// left its transfer to the bitstream: the HDR columns a scan of the same
/// bytes would now write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameDynamicRange {
    pub hdr: String,
    pub hdr_format: Option<String>,
    pub max_cll: Option<i64>,
    pub max_fall: Option<i64>,
    pub mastering_max_luminance: Option<i64>,
    pub luminance_source: String,
}

/// Whether a retained stream document is one the scanner would now ask its
/// first frame about (see `transfer_left_to_bitstream`). The fleet backfill's
/// eligibility, so it reads exactly the rows a fresh scan would.
pub fn stored_document_leaves_transfer_to_bitstream(probe_json: &str) -> bool {
    serde_json::from_str::<Value>(probe_json)
        .is_ok_and(|document| transfer_left_to_bitstream(&document, &parse_probe_json(&document)))
}

/// Classify a retained stream document with its file's first frame, by the
/// scanner's own rules. `None` when the document is not eligible or the frame
/// says the stream is not HDR — the row stays SDR.
pub fn classify_frame_dynamic_range(probe_json: &str, frame: &Value) -> Option<FrameDynamicRange> {
    let document = serde_json::from_str::<Value>(probe_json).ok()?;
    let mut result = parse_probe_json(&document);
    if !transfer_left_to_bitstream(&document, &result) {
        return None;
    }
    apply_frame_dynamic_range(&mut result, &document, frame);
    apply_frame_hdr10plus(&mut result, frame);
    let hdr = result.hdr.take()?;
    if result.luminance_source.as_deref() == Some("none") {
        apply_frame_luminance(&mut result, frame);
    }
    Some(FrameDynamicRange {
        hdr,
        hdr_format: result.hdr_format,
        max_cll: result.max_cll,
        max_fall: result.max_fall,
        mastering_max_luminance: result.mastering_max_luminance,
        luminance_source: result.luminance_source.unwrap_or_else(|| "none".to_owned()),
    })
}

/// Whether a retained stream document is one the scanner would now ask its
/// first frame about HDR10+ (see `hdr10plus_left_to_frames`). The HDR10+
/// backfill's eligibility, so it reads exactly the rows a fresh scan would.
pub fn stored_document_may_carry_hdr10plus(probe_json: &str) -> bool {
    serde_json::from_str::<Value>(probe_json)
        .is_ok_and(|document| hdr10plus_left_to_frames(&parse_probe_json(&document)))
}

/// Whether a retained plain-HDR10 document's first frame shows HDR10+, by the
/// scanner's own rule. False when the document is not eligible.
pub fn frame_shows_hdr10plus(probe_json: &str, frame: &Value) -> bool {
    let Ok(document) = serde_json::from_str::<Value>(probe_json) else {
        return false;
    };
    let mut result = parse_probe_json(&document);
    if !hdr10plus_left_to_frames(&result) {
        return false;
    }
    apply_frame_hdr10plus(&mut result, frame);
    result.hdr_format.as_deref() == Some("HDR10+")
}

/// Whether a file's first frame carries an ST 2094-40 record: for a Dolby
/// Vision title with an HDR10 base, whether that base carries authored
/// HDR10+ (`store::hdr10plus_authored`). The same record test as the plain
/// HDR10 relabel ([`frame_shows_hdr10plus`]); the Dolby Vision label is left
/// as it is, because the record decides the label and this is a second fact.
/// `None` when the document holds no frame: ffprobe can exit cleanly
/// without decoding one, and that is no answer, never "no HDR10+".
pub fn first_frame_carries_hdr10plus(frame: &Value) -> Option<bool> {
    let first = frame
        .get("frames")
        .and_then(Value::as_array)
        .and_then(|frames| frames.first())?;
    Some(
        first
            .get("side_data_list")
            .and_then(Value::as_array)
            .is_some_and(|entries| carries_hdr10plus(entries)),
    )
}

/// The scanner's bounded first-frame read (one frame, one thread, 30 s /
/// 256 KiB, background class) for a file already in the catalog, as the raw
/// ffprobe document for [`classify_frame_dynamic_range`]. `Err` means the
/// read did not happen or ffprobe refused the file.
pub async fn first_frame_document(path: &Path, purpose: &'static str) -> Result<Value, ProbeError> {
    let input = input::prepare(path).await?;
    let result = probe_first_frame(input.location(), Some(1), purpose).await;
    input.finish(result).await
}

fn frame_luminance_from(document: &Value) -> Option<FrameLuminance> {
    let mut observed = ProbeResult::default();
    apply_frame_luminance(&mut observed, document);
    (observed.luminance_source.as_deref() == Some("frame")).then_some(FrameLuminance {
        max_cll: observed.max_cll,
        max_fall: observed.max_fall,
        mastering_max_luminance: observed.mastering_max_luminance,
    })
}

/// One decoded frame of the first playable video: its colour description
/// and its luminance side data, under the luminance read's bounds.
async fn probe_first_frame(
    path: &Path,
    threads: Option<usize>,
    purpose: &'static str,
) -> Result<Value, ProbeError> {
    let mut command = tokio::process::Command::new(ffprobe_bin());
    command.args([
        OsString::from("-threads"),
        OsString::from(threads.unwrap_or(0).to_string()),
        OsString::from("-v"),
        OsString::from("error"),
        OsString::from("-print_format"),
        OsString::from("json"),
        OsString::from("-select_streams"),
        // Uppercase `V` excludes attached pictures, matching the primary
        // probe's first-playable-video selection.
        OsString::from("V:0"),
        OsString::from("-show_frames"),
        OsString::from("-read_intervals"),
        OsString::from("%+#1"),
        OsString::from("-show_entries"),
        OsString::from(
            "frame=color_transfer,color_primaries,color_space:\
                 frame_side_data=side_data_type,max_content,max_average,max_luminance",
        ),
        path.as_os_str().to_owned(),
    ]);
    let output = crate::process::bounded::output_command_captured(
        &mut command,
        FRAME_LUMINANCE_PROBE_TIMEOUT,
        FRAME_LUMINANCE_PROBE_MAX_BYTES,
        crate::process::ChildWork::background(purpose),
    )
    .await
    .map_err(|error| frame_read_io_failure(path, &error))?;
    if !output.status.success() {
        return Err(probe_exit_failure(
            path,
            output.status.code(),
            &output.stderr,
        ));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| ProbeError::Parse(format!("ffprobe frame json: {error}")))
}

/// The bounded launcher's own error: it either never started the child or
/// stopped it. A wall-time or cancellation stop is `Transient`; anything
/// else came from starting it (not found, permission, exec format) and is
/// `Spawn`. Neither is a verdict on the file.
fn frame_read_io_failure(path: &Path, error: &std::io::Error) -> ProbeError {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted => ProbeError::Transient {
            path: path.display().to_string(),
            reason: error.to_string(),
        },
        _ => ProbeError::Spawn(error.to_string()),
    }
}

/// A non-zero exit of ffprobe, for the stream read and the frame read alike.
/// 126 and 127 are the exec convention for "found but not
/// executable" and "not found" — what a wrapper or launcher in front of
/// ffprobe reports when ffprobe itself never ran — so they are `Spawn`, the
/// missing-binary root cause. No exit code means a signal ended the child
/// (the OOM killer, an operator), which is `Transient`. Any other code is
/// ffprobe's refusal of this input: `Failed`.
fn probe_exit_failure(path: &Path, code: Option<i32>, stderr: &[u8]) -> ProbeError {
    let reason = probe_failure_reason(stderr);
    match code {
        Some(code @ (126 | 127)) => ProbeError::Spawn(format!(
            "ffprobe could not be executed (exit {code}): {reason}"
        )),
        None => ProbeError::Transient {
            path: path.display().to_string(),
            reason: format!("ffprobe was killed by a signal: {reason}"),
        },
        code => ProbeError::Failed {
            path: path.display().to_string(),
            code,
            reason,
        },
    }
}

fn layers_graft(layers: super::dv_layers::SplitLayers) -> Value {
    serde_json::json!({"base": layers.base, "enhancement": layers.enhancement})
}

/// The document with its separate layers named, as both stores project them.
fn with_layers(json: &Value, layers: super::dv_layers::SplitLayers) -> Option<String> {
    let mut document = json.clone();
    document.as_object_mut()?.insert(
        super::dv_layers::LAYERS_FIELD.to_owned(),
        layers_graft(layers),
    );
    serde_json::to_string(&document).ok()
}

/// Pure parser over ffprobe JSON — unit-testable without spawning anything.
pub fn parse_probe_json(json: &Value) -> ProbeResult {
    let mut result = ProbeResult {
        raw_json: serde_json::to_string(json).ok(),
        ..Default::default()
    };

    if let Some(format) = json.get("format") {
        result.duration_ms = format
            .get("duration")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<f64>().ok())
            .map(|secs| (secs * 1000.0) as i64);
        result.bitrate = format
            .get("bit_rate")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<i64>().ok());
        result.creation_time = tag(format, "creation_time").and_then(|s| normalize_timestamp(&s));
    }

    let empty = Vec::new();
    let streams = json
        .get("streams")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty);

    let (mut audio_i, mut sub_i) = (0i64, 0i64);
    let iso_bmff = is_iso_bmff_document(json);
    let picture = first_playable_video(json);
    let layers = super::dv_layers::playable_layers(json);
    if let Some(layers) = layers {
        result.raw_json = with_layers(json, layers);
    }

    for stream in streams {
        match stream.get("codec_type").and_then(|v| v.as_str()) {
            // Not attached cover art, a thumbnail or a separate Dolby Vision
            // enhancement layer.
            Some("video") if picture.is_some_and(|picture| std::ptr::eq(picture, stream)) => {
                result.video_codec = str_field(stream, "codec_name");
                result.video_codec_tag = video_codec_tag(stream);
                result.field_order = str_field(stream, "field_order");
                result.video_profile = str_field(stream, "profile");
                result.width = int_field(stream, "width");
                result.height = int_field(stream, "height");
                result.bit_depth = video_bit_depth(stream);
                result.hdr = detect_hdr(stream);
                result.hdr_format = detect_hdr_format(stream);
                result.dolby_vision = detect_dolby_vision(stream);
                if let Some(enhancement) = layers.and_then(|_| super::dv_layers::rpu_stream(json)) {
                    // The record sits on the other track; the picture's own
                    // colour and luminance still describe the base.
                    result.hdr = Some("dolby_vision".to_owned());
                    result.hdr_format = detect_hdr_format(enhancement);
                    result.dolby_vision = DolbyVisionFacts {
                        in_band_only: true,
                        ..detect_dolby_vision(enhancement)
                    };
                }
                apply_stream_luminance(&mut result, stream);
            }
            Some("audio") => {
                result.audio_streams.push(AudioStream {
                    index: audio_i,
                    codec: str_field(stream, "codec_name").unwrap_or_default(),
                    channels: int_field(stream, "channels"),
                    channel_layout: stream
                        .get("channel_layout")
                        .and_then(Value::as_str)
                        .and_then(normalize_source_spelling),
                    profile: stream
                        .get("profile")
                        .and_then(Value::as_str)
                        .and_then(normalize_source_spelling),
                    sample_rate: str_field(stream, "sample_rate")
                        .and_then(|rate| rate.parse::<i64>().ok())
                        .filter(|rate| *rate > 0),
                    language: tag(stream, "language"),
                    title: tag(stream, "title"),
                    default: disposition(stream, "default"),
                    stream_id: stream
                        .get("id")
                        .and_then(Value::as_str)
                        .and_then(normalize_source_spelling),
                    sample_entry: audio_sample_entry(stream, iso_bmff),
                    commentary: disposition(stream, "comment"),
                    descriptions: disposition(stream, "visual_impaired")
                        || disposition(stream, "descriptions"),
                });
                audio_i += 1;
            }
            Some("subtitle") => {
                result.subtitle_streams.push(SubtitleStream {
                    index: sub_i,
                    codec: str_field(stream, "codec_name").unwrap_or_default(),
                    language: tag(stream, "language"),
                    title: tag(stream, "title"),
                    default: disposition(stream, "default"),
                    forced: disposition(stream, "forced"),
                    hearing_impaired: disposition(stream, "hearing_impaired"),
                });
                sub_i += 1;
            }
            _ => {}
        }
    }
    // A parsed probe always answers the field-order question. FFprobe omits
    // the key when its decoder did not set one (typical for HEVC, and every
    // audio-only file has no video stream to ask), and that absence is a
    // probed fact, not missing work: it is spelled `unknown` here, once, so
    // the SQLite and Hiqlite upserts and the background-job facts document
    // all store the token the stored-probe backfill writes for the same
    // bytes. `NULL` in `files.field_order` is then reserved for a row whose
    // probe has never been parsed.
    if result.field_order.is_none() {
        result.field_order = Some(crate::domain::FIELD_ORDER_UNKNOWN.to_owned());
    }
    apply_sampled_dolby_vision(&mut result, json);
    result
}

/// The field-order token the scanner would store for a retained probe
/// document, recovered without reopening any media.
///
/// [`parse_probe_json`] owns the "probed, no field order" spelling, so a
/// stored-probe backfill and a fresh scan agree by construction. A retained
/// document that no longer parses was still a probed row and receives the
/// same [`crate::domain::FIELD_ORDER_UNKNOWN`]; the normal scan remains the
/// only path that can improve the fact.
pub fn field_order_from_stored_probe(probe_json: &str) -> String {
    serde_json::from_str::<Value>(probe_json)
        .ok()
        .and_then(|value| parse_probe_json(&value).field_order)
        .unwrap_or_else(|| crate::domain::FIELD_ORDER_UNKNOWN.to_owned())
}

fn apply_stream_luminance(result: &mut ProbeResult, stream: &Value) {
    let side_data = stream.get("side_data_list").and_then(Value::as_array);
    let found = side_data
        .map(|entries| apply_luminance_entries(result, entries))
        .unwrap_or(false);
    if matches!(
        stream.get("color_transfer").and_then(Value::as_str),
        Some("smpte2084" | "arib-std-b67")
    ) {
        result.luminance_source = Some(if found { "stream" } else { "none" }.to_owned());
    }
}

/// The video stream [`parse_probe_json`] classifies: the first one that is
/// neither an attached picture nor a separate enhancement layer.
fn first_playable_video(document: &Value) -> Option<&Value> {
    super::dv_layers::picture_stream(document)
}

/// Whether the stream read left the selected video's dynamic range to its
/// bitstream: nothing classified it HDR or Dolby Vision, its transfer is
/// absent, `unknown` or `unspecified`, and it is a stream that can carry PQ or
/// HLG — BT.2020 primaries, or 10-bit-or-deeper HEVC, AV1 or VP9.
///
/// Deliberately narrow: an 8-bit H.264 file with an unspecified transfer is
/// SDR on every player, and asking its first frame would only add a second
/// child to every scan of an ordinary library.
fn transfer_left_to_bitstream(document: &Value, result: &ProbeResult) -> bool {
    if result.hdr.is_some() {
        return false;
    }
    let Some(stream) = first_playable_video(document) else {
        return false;
    };
    let unsignalled = matches!(
        stream.get("color_transfer").and_then(Value::as_str),
        None | Some("unknown" | "unspecified")
    );
    let bt2020 = stream.get("color_primaries").and_then(Value::as_str) == Some("bt2020");
    let deep_modern = result.bit_depth.is_some_and(|depth| depth >= 10)
        && matches!(result.video_codec.as_deref(), Some("hevc" | "av1" | "vp9"));
    unsignalled && (bt2020 || deep_modern)
}

/// Classify the selected video again with its first frame's transfer in
/// place of the stream's, through the same [`detect_hdr`] /
/// [`detect_hdr_format`] / luminance rules the stream read uses — so a
/// PQ-in-the-VUI title and a PQ-in-the-container title cannot be labelled
/// differently. A frame that names no transfer, or an SDR one, changes
/// nothing: the stream's own verdict stands.
fn apply_frame_dynamic_range(result: &mut ProbeResult, document: &Value, frame: &Value) {
    let Some(stream) = first_playable_video(document) else {
        return;
    };
    let Some(transfer) = frame
        .get("frames")
        .and_then(Value::as_array)
        .and_then(|frames| frames.first())
        .and_then(|frame| frame.get("color_transfer"))
        .and_then(Value::as_str)
    else {
        return;
    };
    let mut observed = stream.clone();
    let Some(fields) = observed.as_object_mut() else {
        return;
    };
    fields.insert("color_transfer".to_owned(), Value::from(transfer));
    let hdr = detect_hdr(&observed);
    if hdr.is_none() {
        return;
    }
    result.hdr = hdr;
    result.hdr_format = detect_hdr_format(&observed);
    apply_stream_luminance(result, &observed);
}

/// Whether a side-data list holds an SMPTE ST 2094-40 (HDR10+) record.
///
/// FFmpeg names it "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)" on a frame
/// and "HDR10+ Dynamic Metadata (SMPTE 2094-40)" on a packet or stream. Other
/// dynamic-metadata systems (CUVA HDR Vivid, "HDR Dynamic Metadata CUVA …")
/// share the "Dynamic Metadata" words and are not HDR10+.
fn carries_hdr10plus(entries: &[Value]) -> bool {
    entries.iter().any(|side_data| {
        side_data
            .get("side_data_type")
            .and_then(Value::as_str)
            .is_some_and(|kind| {
                kind.contains("SMPTE2094-40")
                    || kind.contains("SMPTE 2094-40")
                    || kind.contains("HDR10+")
            })
    })
}

/// Whether a PQ stream's HDR10+ can only be seen in its frames: the stream
/// read classified it plain HDR10 (not Dolby Vision, whose own record decides
/// it) and it is HEVC or AV1, the codecs that carry ST 2094-40 per frame.
///
/// HDR10+ is per-frame SEI (HEVC) or metadata OBUs (AV1), so FFprobe's
/// stream read lists no record for it. Without this the catalogue labels
/// every HDR10+ title "HDR10" (E-3EDECE2CA6, AC-2).
fn hdr10plus_left_to_frames(result: &ProbeResult) -> bool {
    result.hdr.as_deref() == Some("hdr10")
        && result.hdr_format.as_deref() == Some("HDR10")
        && matches!(result.video_codec.as_deref(), Some("hevc" | "av1"))
}

/// Label the stream HDR10+ when its first frame carries an ST 2094-40
/// record. Only ever refines a plain-HDR10 label; any other verdict stands.
fn apply_frame_hdr10plus(result: &mut ProbeResult, document: &Value) {
    if !hdr10plus_left_to_frames(result) {
        return;
    }
    let carried = document
        .get("frames")
        .and_then(Value::as_array)
        .and_then(|frames| frames.first())
        .and_then(|frame| frame.get("side_data_list"))
        .and_then(Value::as_array)
        .is_some_and(|entries| carries_hdr10plus(entries));
    if carried {
        result.hdr_format = Some("HDR10+".to_owned());
    }
}

fn apply_frame_luminance(result: &mut ProbeResult, document: &Value) {
    let found = document
        .get("frames")
        .and_then(Value::as_array)
        .and_then(|frames| frames.first())
        .and_then(|frame| frame.get("side_data_list"))
        .and_then(Value::as_array)
        .map(|entries| apply_luminance_entries(result, entries))
        .unwrap_or(false);
    if found {
        result.luminance_source = Some("frame".to_owned());
    }
}

fn apply_luminance_entries(result: &mut ProbeResult, entries: &[Value]) -> bool {
    let mut found = false;
    for side_data in entries {
        match side_data.get("side_data_type").and_then(Value::as_str) {
            Some(kind) if kind.contains("Content light level") => {
                result.max_cll = positive_integer(side_data, "max_content");
                result.max_fall = positive_integer(side_data, "max_average");
                found |= result.max_cll.is_some() || result.max_fall.is_some();
            }
            Some(kind) if kind.contains("Mastering display metadata") => {
                result.mastering_max_luminance = side_data
                    .get("max_luminance")
                    .and_then(Value::as_str)
                    .and_then(parse_positive_rational_nits);
                found |= result.mastering_max_luminance.is_some();
            }
            _ => {}
        }
    }
    found
}

fn positive_integer(value: &Value, field: &str) -> Option<i64> {
    value
        .get(field)
        .and_then(|value| value.as_i64().or_else(|| value.as_str()?.parse().ok()))
        .filter(|value| *value > 0)
}

fn parse_positive_rational_nits(value: &str) -> Option<i64> {
    let (numerator, denominator) = value.split_once('/')?;
    let numerator = numerator.parse::<i128>().ok()?;
    let denominator = denominator.parse::<i128>().ok()?;
    if numerator <= 0 || denominator <= 0 {
        return None;
    }
    i64::try_from(numerator / denominator)
        .ok()
        .filter(|value| *value > 0)
}

/// Normalize a container timestamp ("2019-06-14T18:22:03.000000Z",
/// "2019-06-14 18:22:03") to local-naive ISO 8601: `YYYY-MM-DDTHH:MM:SS`.
/// Sorting is all this field is for, so the zone marker and sub-second part
/// are dropped rather than converted — and a value that doesn't start with a
/// plausible date is discarded, since cameras write some remarkable garbage
/// (`0000-00-00T00:00:00Z` being the classic).
fn normalize_timestamp(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let date = raw.get(..10)?;
    let bytes = date.as_bytes();
    let shaped = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit());
    if !shaped || date.starts_with("0000") {
        return None;
    }
    let time = raw
        .get(11..19)
        .filter(|t| t.len() == 8 && t.as_bytes()[2] == b':' && t.as_bytes()[5] == b':');
    Some(match time {
        Some(time) => format!("{date}T{time}"),
        None => date.to_owned(),
    })
}

fn str_field(stream: &Value, key: &str) -> Option<String> {
    stream
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .filter(|s| !s.is_empty())
}

/// Normalize ffprobe's sample-entry spelling without inventing one.
///
/// A tag is useful only when it is the exact four-byte ASCII alphanumeric
/// label carried by the selected stream. ffprobe's zero sentinels mean
/// "unknown", and accepting punctuation, whitespace, or Unicode would make a
/// source-admission value that no ISO-BMFF sample entry can match.
fn video_codec_tag(stream: &Value) -> Option<String> {
    let raw = stream.get("codec_tag_string")?.as_str()?;
    let bytes = raw.as_bytes();
    if bytes.len() != 4 || !bytes.iter().all(u8::is_ascii_alphanumeric) {
        return None;
    }
    let normalized = raw.to_ascii_lowercase();
    (normalized != "0000").then_some(normalized)
}

/// Whether the probe document is of an ISO base media file. FFprobe names its
/// one demuxer for the family `mov,mp4,m4a,3gp,3g2,mj2`, whatever the file is
/// called, so the document answers without the path. A document that does not
/// say (a stored probe without its `format` object) is not one.
fn is_iso_bmff_document(json: &Value) -> bool {
    json.get("format")
        .and_then(|format| format.get("format_name"))
        .and_then(Value::as_str)
        .is_some_and(|names| names.split(',').any(|name| matches!(name, "mp4" | "mov")))
}

/// The sample-entry label an ISO-BMFF audio track is stored under.
///
/// `codec_tag_string` means a sample entry only in that family: MPEG-TS puts
/// a registration descriptor there and Matroska nothing, so every other
/// container answers `None`. [`video_codec_tag`] cannot be reused because the
/// Dolby labels (`ac-3`, `ec-3`) carry a hyphen it rejects, and because an
/// audio label's case is part of it.
fn audio_sample_entry(stream: &Value, iso_bmff: bool) -> Option<String> {
    if !iso_bmff {
        return None;
    }
    stream
        .get("codec_tag_string")
        .and_then(Value::as_str)
        .and_then(crate::domain::normalize_audio_sample_entry)
}

/// The stored audio streams of one row with the sample-entry labels its
/// stored probe document carries, serialized for the catalogue, or `None`
/// when the document adds nothing (another container, no usable label, the
/// label already recorded, or either document unreadable).
///
/// Only the label moves. A stored stream takes it from the document's stream
/// with the same audio ordinal and the same codec name, so a document that
/// no longer describes the stored row labels nothing.
pub fn audio_streams_with_stored_sample_entries(
    probe_json: &str,
    audio_streams: &str,
) -> Option<String> {
    let document = serde_json::from_str::<Value>(probe_json).ok()?;
    let probed = parse_probe_json(&document).audio_streams;
    let mut stored = serde_json::from_str::<Vec<AudioStream>>(audio_streams).ok()?;
    let mut changed = false;
    for stream in &mut stored {
        let label = probed
            .iter()
            .find(|probed| probed.index == stream.index && probed.codec == stream.codec)
            .and_then(|probed| probed.sample_entry.as_deref());
        if let Some(label) = label {
            if stream.sample_entry.as_deref() != Some(label) {
                stream.sample_entry = Some(label.to_owned());
                changed = true;
            }
        }
    }
    changed
        .then(|| serde_json::to_string(&stored).ok())
        .flatten()
}

fn int_field(stream: &Value, key: &str) -> Option<i64> {
    stream.get(key).and_then(|v| v.as_i64())
}

fn tag(stream: &Value, key: &str) -> Option<String> {
    stream
        .get("tags")
        .and_then(|t| t.get(key))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .filter(|s| !s.is_empty())
}

fn disposition(stream: &Value, key: &str) -> bool {
    stream
        .get("disposition")
        .and_then(|d| d.get(key))
        .and_then(|v| v.as_i64())
        .map(|n| n != 0)
        .unwrap_or(false)
}

pub(super) fn is_attached_pic(stream: &Value) -> bool {
    disposition(stream, "attached_pic")
}

/// Bit depth from `bits_per_raw_sample`, falling back to the pixel format
/// (e.g. `yuv420p10le` → 10).
fn video_bit_depth(stream: &Value) -> Option<i64> {
    if let Some(bits) = stream
        .get("bits_per_raw_sample")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<i64>().ok())
    {
        return Some(bits);
    }
    let pix = stream.get("pix_fmt").and_then(|v| v.as_str())?;
    if pix.contains("12le") || pix.contains("12be") || pix.contains("p012") {
        Some(12)
    } else if pix.contains("10le") || pix.contains("10be") || pix.contains("p010") {
        Some(10)
    } else {
        Some(8)
    }
}

/// Classify HDR from color transfer + Dolby Vision side data.
/// Returns "dolby_vision" | "hdr10" | "hlg" | None (SDR/unknown).
fn detect_hdr(stream: &Value) -> Option<String> {
    // Dolby Vision: DOVI config in side_data, or a DV codec tag/profile.
    let has_dovi_side_data = stream
        .get("side_data_list")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter().any(|sd| {
                sd.get("side_data_type")
                    .and_then(|v| v.as_str())
                    .map(|t| t.contains("DOVI") || t.contains("Dolby Vision"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false);
    let dv_tag = stream
        .get("codec_tag_string")
        .and_then(|v| v.as_str())
        .map(|t| matches!(t, "dvh1" | "dvhe" | "dav1" | "dvav"))
        .unwrap_or(false);
    if has_dovi_side_data || dv_tag {
        return Some("dolby_vision".to_owned());
    }

    match stream.get("color_transfer").and_then(|v| v.as_str()) {
        Some("smpte2084") => Some("hdr10".to_owned()),
        Some("arib-std-b67") => Some("hlg".to_owned()),
        _ => None,
    }
}

/// The Dolby Vision configuration record on this stream, if ffprobe emitted
/// one.
///
/// Every field comes straight off the record and stays `None` when the record
/// did not carry it — a missing `dv_profile` and a `dv_profile` of 0 are
/// different facts, and the whole point of moving these out of the display
/// label is that the difference survives.
pub(crate) fn detect_dolby_vision(stream: &Value) -> DolbyVisionFacts {
    let Some(list) = stream.get("side_data_list").and_then(|v| v.as_array()) else {
        return DolbyVisionFacts::default();
    };
    for sd in list {
        let t = sd
            .get("side_data_type")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !(t.contains("DOVI") || t.contains("Dolby Vision")) {
            continue;
        }
        let flag = |key: &str| sd.get(key).and_then(|v| v.as_i64()).map(|value| value != 0);
        return DolbyVisionFacts {
            profile: sd.get("dv_profile").and_then(|v| v.as_i64()),
            level: sd.get("dv_level").and_then(|v| v.as_i64()),
            bl_compat_id: sd
                .get("dv_bl_signal_compatibility_id")
                .and_then(|v| v.as_i64()),
            el_present: flag("el_present_flag"),
            rpu_present: flag("rpu_present_flag"),
            in_band_only: false,
        };
    }
    DolbyVisionFacts::default()
}

/// The display label for a Dolby Vision source, derived from its facts.
///
/// One function, so the string a viewer reads and the numbers the decider uses
/// can never describe different files. Byte for byte what `detect_hdr_format`
/// built inline before M2 — the wording is load-bearing: `has_compatible_dv_base`
/// still falls back to searching it for rows the backfill has not reached.
pub(crate) fn dolby_vision_label(facts: &DolbyVisionFacts) -> String {
    let mut label = match facts.profile {
        Some(profile) => format!("Dolby Vision · Profile {profile}"),
        None => "Dolby Vision".to_owned(),
    };
    match facts.bl_compat_id {
        Some(1) | Some(6) => label.push_str(" (HDR10-compatible)"),
        Some(4) => label.push_str(" (HLG-compatible)"),
        _ => {}
    }
    label
}

/// A richer, human HDR label for display — the Dolby Vision profile number and
/// compatibility, HDR10+ vs HDR10, HLG. Parallels [`detect_hdr`] (which stays
/// coarse for the decision engine); returns None for SDR.
///
/// Since M2 the Dolby Vision half is derived from
/// [`detect_dolby_vision`]'s facts rather than assembled inline, so the string
/// a viewer reads and the numbers the decider uses cannot describe different
/// files.
fn detect_hdr_format(stream: &Value) -> Option<String> {
    let side = stream.get("side_data_list").and_then(|v| v.as_array());

    // Dolby Vision: the profile and base-layer compatibility come from the
    // DOVI configuration record. Compatibility id tells you what a non-DV
    // client sees: 1 = HDR10, 6 = Blu-ray HDR10, 4 = HLG, 2 = SDR.
    let facts = detect_dolby_vision(stream);
    if !facts.is_empty() {
        return Some(dolby_vision_label(&facts));
    }
    // A record that carried the type but no readable field at all still means
    // Dolby Vision, and still has to be named.
    if let Some(list) = side {
        if list.iter().any(|sd| {
            sd.get("side_data_type")
                .and_then(|v| v.as_str())
                .is_some_and(|t| t.contains("DOVI") || t.contains("Dolby Vision"))
        }) {
            return Some("Dolby Vision".to_owned());
        }
    }
    // A DV codec tag with no config record: name it without a profile.
    if stream
        .get("codec_tag_string")
        .and_then(|v| v.as_str())
        .map(|t| matches!(t, "dvh1" | "dvhe" | "dav1" | "dvav"))
        .unwrap_or(false)
    {
        return Some("Dolby Vision".to_owned());
    }

    // HDR10+ carries dynamic metadata (SMPTE 2094-40) as side data. A stream
    // read rarely shows it (it is per-frame SEI); `apply_frame_hdr10plus` asks
    // the first frame for the same record.
    if side.is_some_and(|list| carries_hdr10plus(list)) {
        return Some("HDR10+".to_owned());
    }

    match stream.get("color_transfer").and_then(|v| v.as_str()) {
        Some("smpte2084") => Some("HDR10".to_owned()),
        Some("arib-std-b67") => Some("HLG".to_owned()),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::process::resolve_media_tool;
    use serde_json::json;
    use std::collections::HashMap;
    use std::io::Write as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};

    #[test]
    fn packaged_scanner_and_producer_share_tool_resolution() {
        let package = tempfile::tempdir().expect("package");
        #[cfg(windows)]
        let name = "ffprobe.exe";
        #[cfg(not(windows))]
        let name = "ffprobe";
        let binary = package.path().join(name);
        std::fs::write(&binary, b"pinned packaged probe").expect("artifact");
        let bundled = binary.to_string_lossy().into_owned();
        assert_eq!(
            resolve_media_tool(None, "ffprobe", Some(package.path())),
            bundled
        );
        assert_eq!(
            resolve_media_tool(Some(String::new()), "ffprobe", Some(package.path())),
            bundled
        );
        assert_eq!(
            resolve_media_tool(
                Some("/operator/ffprobe".into()),
                "ffprobe",
                Some(package.path())
            ),
            "/operator/ffprobe"
        );
        assert_eq!(
            resolve_media_tool(None, "ffmpeg", Some(package.path())),
            "ffmpeg"
        );
        assert_eq!(resolve_media_tool(None, "ffprobe", None), "ffprobe");
        std::fs::remove_file(binary).expect("remove companion");
        assert_eq!(
            resolve_media_tool(None, "ffprobe", Some(package.path())),
            "ffprobe"
        );
    }

    #[derive(Clone, Copy)]
    pub(crate) enum FixtureMode {
        SleepDeadline,
        SleepDrop,
        Flood,
        Fail,
        SleepThenJson,
    }

    struct Fixture {
        mode: FixtureMode,
        calls: Arc<AtomicUsize>,
        wall_time: Duration,
    }

    static FIXTURES: OnceLock<Mutex<HashMap<std::path::PathBuf, Fixture>>> = OnceLock::new();

    pub(crate) struct FixtureGuard {
        path: std::path::PathBuf,
        pub(crate) calls: Arc<AtomicUsize>,
    }

    impl Drop for FixtureGuard {
        fn drop(&mut self) {
            FIXTURES
                .get_or_init(Default::default)
                .lock()
                .expect("fixture registry")
                .remove(&self.path);
        }
    }

    pub(crate) fn install_fixture(
        path: &Path,
        mode: FixtureMode,
        wall_time: Duration,
    ) -> FixtureGuard {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let calls = Arc::new(AtomicUsize::new(0));
        let replaced = FIXTURES
            .get_or_init(Default::default)
            .lock()
            .expect("fixture registry")
            .insert(
                path.clone(),
                Fixture {
                    mode,
                    calls: Arc::clone(&calls),
                    wall_time,
                },
            );
        assert!(replaced.is_none(), "one fixture owns each media path");
        FixtureGuard { path, calls }
    }

    pub(super) fn fixture_invocation(path: &Path) -> Option<ProbeInvocation> {
        let registry = FIXTURES.get_or_init(Default::default);
        let registry = registry.lock().expect("fixture registry");
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let fixture = registry.get(&canonical)?;
        let call = fixture.calls.fetch_add(1, Ordering::Relaxed);
        let synthetic_stdout = matches!(fixture.mode, FixtureMode::SleepThenJson) && call > 0;
        let child = match (fixture.mode, call) {
            (FixtureMode::SleepDeadline, _) => "scan::probe::tests::fixture_child_sleep_deadline",
            (FixtureMode::SleepDrop, _) => "scan::probe::tests::fixture_child_sleep_drop",
            (FixtureMode::SleepThenJson, 0) => "scan::probe::tests::fixture_child_sleep_sequence",
            (FixtureMode::Flood, _) => "scan::probe::tests::fixture_child_flood",
            (FixtureMode::Fail, _) => "scan::probe::tests::fixture_child_fail",
            (FixtureMode::SleepThenJson, _) => "scan::probe::tests::fixture_child_json",
        };
        Some(ProbeInvocation {
            program: std::env::current_exe()
                .expect("test executable")
                .into_os_string(),
            args: vec!["--exact".into(), child.into(), "--nocapture".into()],
            wall_time: fixture.wall_time,
            reporter: None,
            synthetic_stdout: synthetic_stdout
                .then(|| br#"{"format":{"duration":"1.0"},"streams":[]}"#.to_vec()),
        })
    }

    fn invoked_as_child(name: &str) -> bool {
        let args = std::env::args().collect::<Vec<_>>();
        args.windows(2)
            .any(|pair| pair[0] == "--exact" && pair[1] == name)
    }

    fn child_pid_file(mode: &str) -> std::path::PathBuf {
        let executable = std::env::current_exe().expect("test executable");
        let name = executable
            .file_name()
            .expect("test executable name")
            .to_string_lossy();
        // The real probe strips TMPDIR. Both processes can derive the same
        // scratch path from the test binary without changing that policy.
        executable.with_file_name(format!(".plurx-scan-probe-{name}-{mode}.pid"))
    }

    #[test]
    fn fixture_child_sleep_deadline() {
        if !invoked_as_child("scan::probe::tests::fixture_child_sleep_deadline") {
            return;
        }
        std::fs::write(
            child_pid_file("sleep-deadline"),
            std::process::id().to_string(),
        )
        .expect("publish child pid");
        std::thread::sleep(Duration::from_secs(300));
    }

    #[test]
    fn fixture_child_sleep_drop() {
        if !invoked_as_child("scan::probe::tests::fixture_child_sleep_drop") {
            return;
        }
        std::fs::write(child_pid_file("sleep-drop"), std::process::id().to_string())
            .expect("publish child pid");
        std::thread::sleep(Duration::from_secs(300));
    }

    #[test]
    fn fixture_child_sleep_sequence() {
        if !invoked_as_child("scan::probe::tests::fixture_child_sleep_sequence") {
            return;
        }
        std::thread::sleep(Duration::from_secs(300));
    }

    #[test]
    fn fixture_child_flood() {
        if !invoked_as_child("scan::probe::tests::fixture_child_flood") {
            return;
        }
        std::fs::write(child_pid_file("flood"), std::process::id().to_string())
            .expect("publish child pid");
        let chunk = vec![b'{'; 64 * 1024];
        let mut stdout = std::io::stdout().lock();
        for _ in 0..1024 {
            stdout.write_all(&chunk).expect("flood stdout");
        }
    }

    #[test]
    fn fixture_child_fail() {
        if !invoked_as_child("scan::probe::tests::fixture_child_fail") {
            return;
        }
        std::io::stderr()
            .write_all(b"/media/fixture.mkv: Permission denied\n")
            .expect("failure stderr");
        std::process::exit(13);
    }

    #[test]
    fn fixture_child_json() {
        if !invoked_as_child("scan::probe::tests::fixture_child_json") {
            return;
        }
        std::io::stdout()
            .write_all(br#"{"format":{"duration":"1.0"},"streams":[]}"#)
            .expect("probe json");
    }

    async fn wait_for_pid(mode: &str) -> u32 {
        let path = child_pid_file(mode);
        for _ in 0..200 {
            // The fixture may be caught between creating the file and
            // writing its pid: only a whole number counts.
            if let Some(pid) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("fixture child did not publish {}", path.display());
    }

    async fn assert_pid_gone(pid: u32) {
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(
            !crate::process::signal(pid, crate::process::ProcessSignal::Terminate)
                .expect("inspect fixture child"),
            "fixture child {pid} survived for two seconds"
        );
    }

    fn media_fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().expect("media fixture");
        let path = directory.path().join("fixture.mkv");
        std::fs::write(&path, b"fixture").expect("media fixture bytes");
        (directory, path)
    }

    #[tokio::test]
    async fn sleeping_probe_is_transient_and_reaped() {
        let _ = std::fs::remove_file(child_pid_file("sleep-deadline"));
        let (_directory, path) = media_fixture();
        let deadline = Duration::from_secs(10);
        let _fixture = install_fixture(&path, FixtureMode::SleepDeadline, deadline);
        let task = tokio::spawn(async move { probe(&path).await });
        let pid = wait_for_pid("sleep-deadline").await;
        assert!(!task.is_finished(), "the live probe is still pending");

        // Once the real child has started, drive the actual probe deadline
        // without depending on how quickly this host schedules the child.
        tokio::time::pause();
        tokio::time::advance(deadline).await;
        tokio::time::resume();
        let error = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("bounded probe cleanup")
            .expect("probe task joined")
            .expect_err("sleeping probe exceeds its deadline");
        assert!(
            matches!(error, ProbeError::Transient { reason, .. } if reason == "ffprobe exceeded 10 s")
        );
        assert_pid_gone(pid).await;
    }

    #[tokio::test]
    async fn flooding_probe_is_capped_drained_and_reaped() {
        let _ = std::fs::remove_file(child_pid_file("flood"));
        let (_directory, path) = media_fixture();
        let _fixture = install_fixture(&path, FixtureMode::Flood, Duration::from_secs(5));
        let error = probe(&path).await.expect_err("flood is not JSON");
        assert!(matches!(error, ProbeError::Parse(_)));
        let pid = wait_for_pid("flood").await;
        assert_pid_gone(pid).await;
    }

    #[tokio::test]
    async fn dropping_probe_future_reaps_its_child() {
        let _ = std::fs::remove_file(child_pid_file("sleep-drop"));
        let (_directory, path) = media_fixture();
        let _fixture = install_fixture(&path, FixtureMode::SleepDrop, Duration::from_secs(300));
        let task = tokio::spawn({
            let path = path.clone();
            async move { probe(&path).await }
        });
        let pid = wait_for_pid("sleep-drop").await;
        task.abort();
        let _ = task.await;
        assert_pid_gone(pid).await;
    }

    #[tokio::test]
    async fn failed_probe_keeps_its_stderr_reason() {
        let (_directory, path) = media_fixture();
        let _fixture = install_fixture(&path, FixtureMode::Fail, Duration::from_secs(5));
        let error = probe(&path)
            .await
            .expect_err("fixture exits unsuccessfully");
        match error {
            ProbeError::Failed { reason, .. } => assert_eq!(reason, "Permission denied"),
            other => panic!("expected permanent probe failure, got {other}"),
        }
    }

    #[test]
    fn audio_profile_is_a_stream_fact_and_object_audio_never_comes_from_titles() {
        use crate::domain::ObjectAudio;
        let cases = [
            (
                "truehd",
                Some("Dolby TrueHD + Dolby Atmos"),
                Some(ObjectAudio::TruehdAtmos),
            ),
            ("truehd", Some("Dolby TrueHD"), Some(ObjectAudio::None)),
            ("truehd", None, None),
            (
                "eac3",
                Some("Dolby Digital Plus + Dolby Atmos"),
                Some(ObjectAudio::Eac3Joc),
            ),
            ("eac3", Some("Dolby Digital Plus"), Some(ObjectAudio::None)),
            ("dts", Some("DTS-HD MA + DTS:X"), Some(ObjectAudio::DtsX)),
            (
                "dts",
                Some("DTS-HD MA + DTS:X IMAX"),
                Some(ObjectAudio::DtsX),
            ),
            ("dts", Some("DTS-HD MA"), Some(ObjectAudio::None)),
            ("dts", None, None),
            ("aac", Some("LC"), Some(ObjectAudio::None)),
            ("flac", None, Some(ObjectAudio::None)),
        ];
        for (codec, profile, expected) in cases {
            let mut stream = json!({
                "codec_type": "audio", "codec_name": codec, "channels": 8,
                // A title never decides object audio.
                "tags": {"title": "English Dolby Atmos DTS:X"},
            });
            if let Some(profile) = profile {
                stream["profile"] = json!(profile);
            }
            let result = parse_probe_json(&json!({"streams": [stream]}));
            let audio = &result.audio_streams[0];
            assert_eq!(audio.profile.as_deref(), profile, "{codec} {profile:?}");
            assert_eq!(audio.object_audio(), expected, "{codec} {profile:?}");
        }

        // The spelling is bounded and opaque like the channel layout.
        for (raw, expected) in [
            (
                json!(" Dolby TrueHD + Dolby Atmos "),
                Some("Dolby TrueHD + Dolby Atmos"),
            ),
            (json!("unknown"), None),
            (json!("x".repeat(257)), None),
            (json!(30), None),
        ] {
            let result = parse_probe_json(&json!({"streams": [{
                "codec_type": "audio", "codec_name": "truehd", "profile": raw,
            }]}));
            assert_eq!(result.audio_streams[0].profile.as_deref(), expected);
        }

        // Rows stored before the fact existed keep no profile and do not
        // grow a key when written back.
        let legacy = json!({"index": 0, "codec": "truehd", "channels": 8,
            "language": null, "title": "Atmos", "default": true});
        let restored: AudioStream = serde_json::from_value(legacy).expect("legacy audio fact");
        assert_eq!(restored.profile, None);
        assert_eq!(restored.object_audio(), None);
        assert!(serde_json::to_value(restored)
            .expect("serialize legacy audio fact")
            .get("profile")
            .is_none());
    }

    /// The container stream id and the role dispositions are kept as facts:
    /// the id is what proves an HDMV TrueHD stream and its embedded AC-3 are
    /// one program, and the roles only ever exclude a track. Titles are never
    /// read for either.
    #[test]
    fn audio_stream_id_and_roles_are_container_facts() {
        let result = parse_probe_json(&json!({"streams": [
            {"codec_type": "audio", "codec_name": "truehd", "id": "0x1100", "channels": 8},
            {"codec_type": "audio", "codec_name": "ac3", "id": "0x1100", "channels": 6},
            {"codec_type": "audio", "codec_name": "ac3", "id": " 0x1101 ", "channels": 2,
                "disposition": {"comment": 1}},
            {"codec_type": "audio", "codec_name": "aac", "channels": 2,
                "disposition": {"visual_impaired": 1}},
            {"codec_type": "audio", "codec_name": "eac3", "channels": 6,
                "disposition": {"descriptions": 1},
                "tags": {"title": "Director's Commentary"}},
        ]}));
        let audio = &result.audio_streams;
        assert_eq!(audio[0].stream_id.as_deref(), Some("0x1100"));
        assert_eq!(audio[0].stream_id, audio[1].stream_id);
        assert_eq!(audio[2].stream_id.as_deref(), Some("0x1101"));
        assert_eq!(audio[3].stream_id, None);
        let roles: Vec<_> = audio
            .iter()
            .map(|a| (a.commentary, a.descriptions))
            .collect();
        assert_eq!(
            roles,
            [
                (false, false),
                (false, false),
                (true, false),
                (false, true),
                // A commentary title without the disposition is not a fact.
                (false, true),
            ]
        );

        // Rows stored before the facts existed restore as unknown and do not
        // grow keys when written back.
        let legacy = json!({"index": 0, "codec": "truehd", "channels": 8,
            "language": null, "title": null, "default": true});
        let restored: AudioStream = serde_json::from_value(legacy.clone()).expect("legacy row");
        assert_eq!(restored.stream_id, None);
        assert!(!restored.commentary && !restored.descriptions);
        let written = serde_json::to_value(restored).expect("serialize legacy row");
        for key in ["stream_id", "commentary", "descriptions"] {
            assert!(written.get(key).is_none(), "{key}");
        }
    }

    #[test]
    fn source_channel_layout_is_bounded_opaque_and_never_inferred() {
        let cases = [
            (json!(" 5.1 "), Some("5.1")),
            (json!("5.1(side)"), Some("5.1(side)")),
            (json!("future-layout"), Some("future-layout")),
            (json!(""), None),
            (json!(" UNKNOWN "), None),
            (json!("n/A"), None),
            (json!("5.1\n"), None),
            (json!("x".repeat(257)), None),
            (json!(6), None),
            (json!(["FL", "FR"]), None),
            (json!({"name": "5.1"}), None),
            (json!(null), None),
        ];
        for (layout, expected) in cases {
            let document = json!({"streams": [{
                "codec_type": "audio", "codec_name": "aac", "channels": 6,
                "channel_layout": layout,
            }]});
            let result = parse_probe_json(&document);
            assert_eq!(result.audio_streams[0].channel_layout.as_deref(), expected);
            assert_eq!(result.audio_streams[0].channels, Some(6));
            assert_eq!(
                serde_json::from_str::<Value>(
                    result.raw_json.as_deref().expect("retained raw probe")
                )
                .expect("raw probe JSON"),
                document
            );
            let stored = json!({"index": 0, "codec": "aac", "channels": 6,
                "channel_layout": document["streams"][0]["channel_layout"],
                "language": null, "title": null, "default": false});
            let restored: AudioStream = serde_json::from_value(stored).expect("stored audio fact");
            assert_eq!(restored.channel_layout.as_deref(), expected);
        }
        let legacy = json!({"index": 0, "codec": "aac", "channels": 6,
            "language": null, "title": null, "default": false});
        let restored: AudioStream = serde_json::from_value(legacy).expect("legacy audio fact");
        assert_eq!(restored.channel_layout, None);
        assert!(serde_json::to_value(restored)
            .expect("serialize legacy audio fact")
            .get("channel_layout")
            .is_none());
        let result = parse_probe_json(&json!({"streams": [{
            "codec_type": "audio", "channels": 6,
        }]}));
        assert_eq!(result.audio_streams[0].channel_layout, None);
    }

    #[test]
    fn parses_hdr10_movie() {
        let j = json!({
            "format": { "duration": "7200.5", "bit_rate": "25000000" },
            "streams": [
                { "codec_type": "video", "codec_name": "hevc", "profile": "Main 10",
                  "width": 3840, "height": 2160, "pix_fmt": "yuv420p10le",
                  "color_transfer": "smpte2084" },
                { "codec_type": "audio", "codec_name": "truehd", "channels": 8,
                  "sample_rate": "48000",
                  "disposition": { "default": 1 }, "tags": { "language": "eng" } },
                { "codec_type": "audio", "codec_name": "ac3", "channels": 6,
                  "tags": { "language": "fre" } },
                { "codec_type": "subtitle", "codec_name": "subrip",
                  "disposition": { "default": 0, "forced": 0 },
                  "tags": { "language": "eng" } }
            ]
        });
        let p = parse_probe_json(&j);
        assert_eq!(p.duration_ms, Some(7_200_500));
        assert_eq!(p.bitrate, Some(25_000_000));
        assert_eq!(p.video_codec.as_deref(), Some("hevc"));
        assert_eq!(p.width, Some(3840));
        assert_eq!(p.bit_depth, Some(10));
        assert_eq!(p.hdr.as_deref(), Some("hdr10"));
        assert_eq!(p.audio_streams.len(), 2);
        assert_eq!(p.audio_streams[0].codec, "truehd");
        assert_eq!(p.audio_streams[0].channels, Some(8));
        assert_eq!(p.audio_streams[0].sample_rate, Some(48_000));
        assert!(p.audio_streams[0].default);
        assert_eq!(p.audio_streams[1].index, 1);
        assert_eq!(p.subtitle_streams.len(), 1);
        assert_eq!(p.subtitle_streams[0].language.as_deref(), Some("eng"));
    }

    #[test]
    fn parses_stream_luminance_metadata_in_source_units() {
        let document = json!({"streams": [{
            "codec_type": "video",
            "color_transfer": "smpte2084",
            "side_data_list": [
                {"side_data_type": "Content light level metadata",
                 "max_content": 4000, "max_average": 1000},
                {"side_data_type": "Mastering display metadata",
                 "max_luminance": "40000000/10000"}
            ]
        }]});
        let result = parse_probe_json(&document);
        assert_eq!(result.max_cll, Some(4000));
        assert_eq!(result.max_fall, Some(1000));
        assert_eq!(result.mastering_max_luminance, Some(4000));
        assert_eq!(result.luminance_source.as_deref(), Some("stream"));
    }

    #[test]
    fn frame_luminance_upgrades_an_hdr_stream_observed_without_metadata() {
        let mut result = parse_probe_json(&json!({"streams": [{
            "codec_type": "video", "color_transfer": "smpte2084"
        }]}));
        assert_eq!(result.luminance_source.as_deref(), Some("none"));
        apply_frame_luminance(
            &mut result,
            &json!({"frames": [{"side_data_list": [{
                "side_data_type": "Content light level metadata",
                "max_content": "1000", "max_average": "400"
            }]}]}),
        );
        assert_eq!(result.max_cll, Some(1000));
        assert_eq!(result.max_fall, Some(400));
        assert_eq!(result.luminance_source.as_deref(), Some("frame"));
    }

    /// The lab's F4 title: HEVC Main10 with PQ and HDR10 SEI in the bitstream
    /// and a Matroska `Colour` element carrying only matrix and range. The
    /// bound FFprobe reports the stream transfer `unknown`; the first frame
    /// reports `smpte2084` with mastering and content-light side data.
    fn vui_only_stream(transfer: Option<&str>, primaries: Option<&str>) -> Value {
        let mut stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "hevc",
            "profile": "Main 10", "pix_fmt": "yuv420p10le",
            "width": 1920, "height": 1080, "color_space": "bt2020nc",
            "disposition": {"attached_pic": 0}
        });
        if let Some(transfer) = transfer {
            stream["color_transfer"] = json!(transfer);
        }
        if let Some(primaries) = primaries {
            stream["color_primaries"] = json!(primaries);
        }
        json!({"format": {"duration": "60.0"}, "streams": [stream]})
    }

    fn first_frame(transfer: &str, side_data: Value) -> Value {
        json!({"frames": [{
            "color_space": "bt2020nc", "color_primaries": "bt2020",
            "color_transfer": transfer, "side_data_list": side_data
        }]})
    }

    #[test]
    fn a_vui_only_pq_stream_is_classified_hdr10_from_its_first_frame() {
        let document = vui_only_stream(Some("unknown"), None);
        let mut result = parse_probe_json(&document);
        assert_eq!(result.hdr, None, "the stream read alone says SDR");
        assert!(transfer_left_to_bitstream(&document, &result));

        let frame = first_frame(
            "smpte2084",
            json!([
                {"side_data_type": "H.26[45] User Data Unregistered SEI message"},
                {"side_data_type": "Mastering display metadata",
                 "max_luminance": "10000000/10000"},
                {"side_data_type": "Content light level metadata",
                 "max_content": 1000, "max_average": 400}
            ]),
        );
        apply_frame_dynamic_range(&mut result, &document, &frame);
        assert_eq!(result.hdr.as_deref(), Some("hdr10"));
        assert_eq!(result.hdr_format.as_deref(), Some("HDR10"));
        assert_eq!(result.luminance_source.as_deref(), Some("none"));
        // The scan then reads the same frame's luminance, as for any HDR
        // stream whose container carried none.
        apply_frame_luminance(&mut result, &frame);
        assert_eq!(result.luminance_source.as_deref(), Some("frame"));
        assert_eq!(result.max_cll, Some(1000));
        assert_eq!(result.max_fall, Some(400));
        assert_eq!(result.mastering_max_luminance, Some(1000));
        // The retained document is the stream read, unchanged: held-source
        // admission compares it against a fresh stream probe.
        assert!(!result
            .raw_json
            .as_deref()
            .expect("raw json")
            .contains("smpte2084"));
    }

    #[test]
    fn a_vui_only_hlg_stream_is_classified_hlg_from_its_first_frame() {
        let document = vui_only_stream(None, Some("bt2020"));
        let mut result = parse_probe_json(&document);
        assert!(transfer_left_to_bitstream(&document, &result));
        apply_frame_dynamic_range(
            &mut result,
            &document,
            &first_frame("arib-std-b67", json!([])),
        );
        assert_eq!(result.hdr.as_deref(), Some("hlg"));
        assert_eq!(result.hdr_format.as_deref(), Some("HLG"));
        assert_eq!(result.luminance_source.as_deref(), Some("none"));
    }

    #[test]
    fn a_ten_bit_sdr_stream_stays_sdr_after_its_first_frame() {
        for frame_transfer in ["bt709", "unknown"] {
            let document = vui_only_stream(Some("unknown"), None);
            let mut result = parse_probe_json(&document);
            assert!(transfer_left_to_bitstream(&document, &result));
            apply_frame_dynamic_range(
                &mut result,
                &document,
                &first_frame(frame_transfer, json!([])),
            );
            assert_eq!(result.hdr, None, "{frame_transfer}");
            assert_eq!(result.hdr_format, None, "{frame_transfer}");
            assert_eq!(result.luminance_source, None, "{frame_transfer}");
        }
    }

    #[test]
    fn a_catalogued_document_is_reclassified_by_the_scanners_rules() {
        let pq = serde_json::to_string(&vui_only_stream(Some("unknown"), None)).expect("json");
        assert!(stored_document_leaves_transfer_to_bitstream(&pq));
        let frame = first_frame(
            "smpte2084",
            json!([{"side_data_type": "Content light level metadata",
                    "max_content": 1000, "max_average": 400}]),
        );
        assert_eq!(
            classify_frame_dynamic_range(&pq, &frame),
            Some(FrameDynamicRange {
                hdr: "hdr10".to_owned(),
                hdr_format: Some("HDR10".to_owned()),
                max_cll: Some(1000),
                max_fall: Some(400),
                mastering_max_luminance: None,
                luminance_source: "frame".to_owned(),
            })
        );
        assert_eq!(
            classify_frame_dynamic_range(&pq, &first_frame("bt709", json!([]))),
            None,
            "a frame that says SDR leaves the row SDR"
        );
        let signalled = serde_json::to_string(&vui_only_stream(Some("bt709"), None)).expect("json");
        assert!(!stored_document_leaves_transfer_to_bitstream(&signalled));
        assert_eq!(classify_frame_dynamic_range(&signalled, &frame), None);
        assert!(!stored_document_leaves_transfer_to_bitstream("not json"));
    }

    #[test]
    fn only_a_stream_that_can_carry_hdr_asks_its_first_frame() {
        // Signalled streams are classified from the stream.
        for transfer in ["smpte2084", "arib-std-b67", "bt709"] {
            let document = vui_only_stream(Some(transfer), None);
            let result = parse_probe_json(&document);
            assert!(
                !transfer_left_to_bitstream(&document, &result),
                "{transfer}"
            );
        }
        // Ordinary 8-bit H.264 with an unspecified transfer is SDR.
        let h264 = json!({"streams": [{
            "codec_type": "video", "codec_name": "h264", "pix_fmt": "yuv420p",
            "color_transfer": "unknown"
        }]});
        assert!(!transfer_left_to_bitstream(&h264, &parse_probe_json(&h264)));
        // 8-bit HEVC without BT.2020 primaries is not an HDR candidate either.
        let hevc8 = json!({"streams": [{
            "codec_type": "video", "codec_name": "hevc", "pix_fmt": "yuv420p",
            "color_transfer": "unspecified"
        }]});
        assert!(!transfer_left_to_bitstream(
            &hevc8,
            &parse_probe_json(&hevc8)
        ));
        // Dolby Vision is decided from its configuration record, not a frame.
        let dovi = json!({"streams": [{
            "codec_type": "video", "codec_name": "hevc", "pix_fmt": "yuv420p10le",
            "side_data_list": [{"side_data_type": "DOVI configuration record",
                                "dv_profile": 5}]
        }]});
        assert!(!transfer_left_to_bitstream(&dovi, &parse_probe_json(&dovi)));
        // The selected stream is the first playable video, not cover art.
        let with_cover = json!({"streams": [
            {"codec_type": "video", "codec_name": "mjpeg", "pix_fmt": "yuvj420p",
             "disposition": {"attached_pic": 1}},
            {"codec_type": "video", "codec_name": "av1", "pix_fmt": "yuv420p10le",
             "color_transfer": "unknown", "disposition": {"attached_pic": 0}}
        ]});
        assert!(transfer_left_to_bitstream(
            &with_cover,
            &parse_probe_json(&with_cover)
        ));
    }

    /// The first frame of an HDR10+ HEVC Main10 stream exactly as FFprobe 9.1
    /// prints it under `probe_first_frame`'s arguments (x265 4.3 encode with
    /// `--dhdr10-info`; E-3EDECE2CA6). The stream read of the same file lists
    /// no side data at all.
    fn hdr10plus_first_frame() -> Value {
        json!({"frames": [{
            "color_space": "bt2020nc", "color_primaries": "bt2020",
            "color_transfer": "smpte2084",
            "side_data_list": [
                {"side_data_type": "Content light level metadata",
                 "max_content": 0, "max_average": 0},
                {"side_data_type": "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)"}
            ]
        }]})
    }

    fn pq_stream(codec: &str) -> Value {
        let mut document = vui_only_stream(Some("smpte2084"), Some("bt2020"));
        document["streams"][0]["codec_name"] = json!(codec);
        document
    }

    #[test]
    fn an_hdr10plus_stream_is_labelled_from_its_first_frame() {
        for codec in ["hevc", "av1"] {
            let document = pq_stream(codec);
            let mut result = parse_probe_json(&document);
            assert_eq!(
                result.hdr_format.as_deref(),
                Some("HDR10"),
                "{codec}: stream read"
            );
            assert!(hdr10plus_left_to_frames(&result), "{codec}");
            apply_frame_hdr10plus(&mut result, &hdr10plus_first_frame());
            assert_eq!(
                result.hdr.as_deref(),
                Some("hdr10"),
                "{codec}: coarse type unchanged"
            );
            assert_eq!(result.hdr_format.as_deref(), Some("HDR10+"), "{codec}");
        }
    }

    #[test]
    fn only_st_2094_40_makes_a_stream_hdr10plus() {
        // A frame without the record, and CUVA HDR Vivid (which shares the
        // "Dynamic Metadata" words), leave plain HDR10.
        for side_data in [
            json!([{"side_data_type": "Mastering display metadata"}]),
            json!([{"side_data_type": "HDR Dynamic Metadata CUVA 005.1 2021 (Vivid)"}]),
            json!([]),
        ] {
            let mut result = parse_probe_json(&pq_stream("hevc"));
            apply_frame_hdr10plus(&mut result, &first_frame("smpte2084", side_data.clone()));
            assert_eq!(result.hdr_format.as_deref(), Some("HDR10"), "{side_data}");
        }
        // The same rule at stream level: FFmpeg's packet name is HDR10+, the
        // Vivid one is not.
        let mut stream = pq_stream("hevc");
        stream["streams"][0]["side_data_list"] =
            json!([{"side_data_type": "HDR10+ Dynamic Metadata (SMPTE 2094-40)"}]);
        assert_eq!(
            parse_probe_json(&stream).hdr_format.as_deref(),
            Some("HDR10+")
        );
        stream["streams"][0]["side_data_list"] =
            json!([{"side_data_type": "HDR Dynamic Metadata CUVA 005.1 2021 (Vivid)"}]);
        assert_eq!(
            parse_probe_json(&stream).hdr_format.as_deref(),
            Some("HDR10")
        );
    }

    #[test]
    fn only_a_plain_hdr10_hevc_or_av1_stream_asks_its_frame_for_hdr10plus() {
        // HLG, SDR and an H.264 PQ stream are not HDR10+ candidates.
        let hlg = vui_only_stream(Some("arib-std-b67"), Some("bt2020"));
        let sdr = vui_only_stream(Some("bt709"), None);
        let mut h264 = pq_stream("hevc");
        h264["streams"][0]["codec_name"] = json!("h264");
        for document in [hlg, sdr, h264] {
            let mut result = parse_probe_json(&document);
            assert!(!hdr10plus_left_to_frames(&result), "{document}");
            let before = result.hdr_format.clone();
            apply_frame_hdr10plus(&mut result, &hdr10plus_first_frame());
            assert_eq!(result.hdr_format, before, "{document}");
        }
        // Dolby Vision is named from its configuration record.
        let mut dovi = pq_stream("hevc");
        dovi["streams"][0]["side_data_list"] = json!([{"side_data_type": "DOVI configuration record", "dv_profile": 8,
                    "dv_bl_signal_compatibility_id": 1}]);
        let result = parse_probe_json(&dovi);
        assert!(!hdr10plus_left_to_frames(&result));
    }

    #[test]
    fn a_first_frame_carries_hdr10plus_only_with_an_st_2094_40_record() {
        assert_eq!(
            first_frame_carries_hdr10plus(&hdr10plus_first_frame()),
            Some(true)
        );
        for side_data in [
            json!([{"side_data_type": "Mastering display metadata"}]),
            json!([{"side_data_type": "HDR Dynamic Metadata CUVA 005.1 2021 (Vivid)"}]),
            json!([{"side_data_type": "Dolby Vision RPU Data"}]),
            json!([]),
        ] {
            assert_eq!(
                first_frame_carries_hdr10plus(&first_frame("smpte2084", side_data.clone())),
                Some(false),
                "{side_data}"
            );
        }
        assert_eq!(
            first_frame_carries_hdr10plus(&json!({"frames": [{}]})),
            Some(false)
        );
        // No decoded frame is no answer.
        assert_eq!(first_frame_carries_hdr10plus(&json!({})), None);
        assert_eq!(first_frame_carries_hdr10plus(&json!({"frames": []})), None);
    }

    #[test]
    fn a_catalogued_plain_hdr10_document_is_asked_about_hdr10plus() {
        let hevc = serde_json::to_string(&pq_stream("hevc")).expect("json");
        assert!(stored_document_may_carry_hdr10plus(&hevc));
        assert!(frame_shows_hdr10plus(&hevc, &hdr10plus_first_frame()));
        assert!(!frame_shows_hdr10plus(
            &hevc,
            &first_frame(
                "smpte2084",
                json!([{"side_data_type": "Mastering display metadata"}])
            )
        ));
        let hlg =
            serde_json::to_string(&vui_only_stream(Some("arib-std-b67"), None)).expect("json");
        assert!(!stored_document_may_carry_hdr10plus(&hlg));
        assert!(!frame_shows_hdr10plus(&hlg, &hdr10plus_first_frame()));
        assert!(!stored_document_may_carry_hdr10plus("not json"));
    }

    #[test]
    fn a_catalogued_unsignalled_hdr10plus_document_is_reclassified_hdr10plus() {
        let pq = serde_json::to_string(&vui_only_stream(Some("unknown"), None)).expect("json");
        let observed = classify_frame_dynamic_range(&pq, &hdr10plus_first_frame())
            .expect("the first frame is PQ");
        assert_eq!(observed.hdr, "hdr10");
        assert_eq!(observed.hdr_format.as_deref(), Some("HDR10+"));
    }

    /// The stream read goes through the same classification, so a probe job
    /// ends `probe_refused` only on ffprobe's own answer about the file.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stream_probe_that_never_ran_or_was_killed_is_no_file_verdict() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().expect("tempdir");
        let media = directory.path().join("title.mkv");
        std::fs::write(&media, b"bytes").expect("media");
        for (script, verdict) in [
            ("exit 127", false),
            ("exit 126", false),
            ("kill -KILL $$", false),
            ("echo 'Invalid data found' >&2; exit 1", true),
        ] {
            let program = directory.path().join("ffprobe");
            std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).expect("script");
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
                .expect("mode");
            let mut command = tokio::process::Command::new(&program);
            let output = crate::process::bounded::output_command_captured(
                &mut command,
                std::time::Duration::from_secs(20),
                SCAN_PROBE_MAX_BYTES,
                crate::process::ChildWork::background("probe exit test"),
            )
            .await
            .expect("ran");
            assert!(!output.status.success(), "{script}");
            let error = probe_exit_failure(&media, output.status.code(), &output.stderr);
            assert_eq!(error.is_file_verdict(), verdict, "{script}: {error}");
        }
    }

    #[test]
    fn a_frame_read_failure_is_a_file_verdict_only_when_ffprobe_ran() {
        let path = Path::new("/media/title.mkv");
        let refused = probe_exit_failure(path, Some(1), b"Invalid data found");
        assert!(matches!(refused, ProbeError::Failed { code: Some(1), .. }));
        assert!(refused.is_file_verdict());
        for code in [126, 127] {
            let unrunnable = probe_exit_failure(path, Some(code), b"");
            assert!(matches!(unrunnable, ProbeError::Spawn(_)), "exit {code}");
            assert!(!unrunnable.is_file_verdict());
        }
        let killed = probe_exit_failure(path, None, b"");
        assert!(matches!(killed, ProbeError::Transient { .. }));
        assert!(!killed.is_file_verdict());

        use std::io::{Error, ErrorKind};
        for kind in [
            ErrorKind::NotFound,
            ErrorKind::PermissionDenied,
            ErrorKind::Other,
        ] {
            let error = frame_read_io_failure(path, &Error::new(kind, "spawn"));
            assert!(matches!(error, ProbeError::Spawn(_)), "{kind:?}");
            assert!(!error.is_file_verdict());
        }
        for kind in [ErrorKind::TimedOut, ErrorKind::Interrupted] {
            let error = frame_read_io_failure(path, &Error::new(kind, "stopped"));
            assert!(matches!(error, ProbeError::Transient { .. }), "{kind:?}");
            assert!(!error.is_file_verdict());
        }
        assert!(ProbeError::Parse("truncated".into()).is_file_verdict());
    }

    #[test]
    fn a_catalogued_file_frame_read_reports_only_what_the_frame_carries() {
        assert_eq!(
            frame_luminance_from(&json!({"frames": [{"side_data_list": [
                {"side_data_type": "Mastering display metadata",
                 "max_luminance": "40000000/10000"},
                {"side_data_type": "Content light level metadata",
                 "max_content": 2008, "max_average": 612}
            ]}]})),
            Some(FrameLuminance {
                max_cll: Some(2008),
                max_fall: Some(612),
                mastering_max_luminance: Some(4000),
            })
        );
        // A frame with only unrelated side data, a zero CLL (which the
        // scanner ignores) or no frame at all is an observation of nothing.
        assert_eq!(
            frame_luminance_from(&json!({"frames": [{"side_data_list": [
                {"side_data_type": "H.26[45] User Data Unregistered SEI message"}
            ]}]})),
            None
        );
        assert_eq!(
            frame_luminance_from(&json!({"frames": [{"side_data_list": [
                {"side_data_type": "Content light level metadata",
                 "max_content": 0, "max_average": 0}
            ]}]})),
            None
        );
        assert_eq!(frame_luminance_from(&json!({"frames": []})), None);
    }

    #[test]
    fn frame_luminance_upgrades_dolby_vision_with_a_pq_base_layer() {
        let mut result = parse_probe_json(&json!({"streams": [{
            "codec_type": "video",
            "color_transfer": "smpte2084",
            "side_data_list": [{
                "side_data_type": "DOVI configuration record",
                "dv_profile": 7,
                "dv_bl_signal_compatibility_id": 1
            }]
        }]}));
        assert_eq!(result.hdr.as_deref(), Some("dolby_vision"));
        assert_eq!(result.luminance_source.as_deref(), Some("none"));

        apply_frame_luminance(
            &mut result,
            &json!({"frames": [{"side_data_list": [{
                "side_data_type": "Content light level metadata",
                "max_content": "4000",
                "max_average": "1000"
            }]}]}),
        );
        assert_eq!(result.max_cll, Some(4000));
        assert_eq!(result.max_fall, Some(1000));
        assert_eq!(result.luminance_source.as_deref(), Some("frame"));
    }

    #[test]
    fn absent_luminance_is_an_observation_only_for_hdr() {
        let hdr = parse_probe_json(&json!({"streams": [{
            "codec_type": "video", "color_transfer": "arib-std-b67"
        }]}));
        assert_eq!(hdr.luminance_source.as_deref(), Some("none"));
        let sdr = parse_probe_json(&json!({"streams": [{
            "codec_type": "video", "color_transfer": "bt709"
        }]}));
        assert_eq!(sdr.luminance_source, None);
    }

    /// SDH is a *disposition*, not a naming convention. Reading the flag the
    /// muxer authored is what lets an accessibility rendition be tagged as
    /// one when its title says nothing — and what stops the tag depending on
    /// whoever named the track.
    #[test]
    fn subtitle_dispositions_include_hearing_impaired() {
        let j = json!({
            "streams": [
                { "codec_type": "subtitle", "codec_name": "subrip",
                  "disposition": { "default": 1, "forced": 0, "hearing_impaired": 1 },
                  "tags": { "language": "eng", "title": "English" } },
                { "codec_type": "subtitle", "codec_name": "subrip",
                  "disposition": { "default": 0, "forced": 1 },
                  "tags": { "language": "eng", "title": "Forced" } }
            ]
        });
        let p = parse_probe_json(&j);
        let sdh = &p.subtitle_streams[0];
        assert!(sdh.hearing_impaired, "a bland title, an authored flag");
        assert!(sdh.default);
        assert!(!sdh.forced);
        // The other track has no such key at all, which is not the same as
        // having it set — an absent disposition is a plain "no".
        assert!(!p.subtitle_streams[1].hearing_impaired);
        assert!(p.subtitle_streams[1].forced);
    }

    /// A library probed before plurx read this flag keeps its stored JSON
    /// until something re-probes it, so the field has to survive being
    /// absent — deserializing to `false`, which routes those tracks back to
    /// the title sniff they always used.
    #[test]
    fn probe_json_written_before_the_flag_existed_still_deserializes() {
        let stored = r#"[{"index":0,"codec":"subrip","language":"eng",
                          "title":"English SDH","default":false,"forced":false}]"#;
        let tracks: Vec<crate::domain::SubtitleStream> =
            serde_json::from_str(stored).expect("old probe rows still load");
        assert_eq!(tracks.len(), 1);
        assert!(!tracks[0].hearing_impaired);
        assert_eq!(tracks[0].title.as_deref(), Some("English SDH"));
    }

    #[test]
    fn hdr_format_reports_dv_profile_and_compat() {
        let j = json!({
            "streams": [{
                "codec_type": "video", "codec_name": "hevc",
                "side_data_list": [{
                    "side_data_type": "DOVI configuration record",
                    "dv_profile": 7, "dv_bl_signal_compatibility_id": 6
                }]
            }]
        });
        let p = parse_probe_json(&j);
        assert_eq!(p.hdr.as_deref(), Some("dolby_vision")); // coarse type unchanged
        assert_eq!(
            p.hdr_format.as_deref(),
            Some("Dolby Vision · Profile 7 (HDR10-compatible)")
        );
    }

    /// The record's own fields, as columns — and the label built from them.
    ///
    /// The two used to be one inline block, so a fact the label had no way to
    /// spell (an enhancement layer, an RPU) simply did not survive the scan.
    /// Those two decide whether a Profile 7 disc can be converted to
    /// single-layer Profile 8.1, which no display string can carry.
    #[test]
    fn the_dolby_vision_record_survives_as_facts_not_only_as_a_label() {
        let j = json!({
            "streams": [{
                "codec_type": "video", "codec_name": "hevc",
                "side_data_list": [{
                    "side_data_type": "DOVI configuration record",
                    "dv_version_major": 1,
                    "dv_profile": 7, "dv_level": 6,
                    "dv_bl_signal_compatibility_id": 6,
                    "rpu_present_flag": 1, "el_present_flag": 1, "bl_present_flag": 1
                }]
            }]
        });
        let p = parse_probe_json(&j);
        assert_eq!(p.dolby_vision.profile, Some(7));
        assert_eq!(p.dolby_vision.level, Some(6));
        assert_eq!(p.dolby_vision.bl_compat_id, Some(6));
        assert_eq!(p.dolby_vision.el_present, Some(true));
        assert_eq!(p.dolby_vision.rpu_present, Some(true));
        // The label is derived from exactly those facts, byte for byte what
        // it was before the columns existed — `has_compatible_dv_base` still
        // falls back to reading it for rows the backfill has not reached.
        assert_eq!(
            p.hdr_format.as_deref(),
            Some("Dolby Vision · Profile 7 (HDR10-compatible)")
        );

        // A single-layer Profile 5: no enhancement layer, no compatible base.
        let j = json!({
            "streams": [{
                "codec_type": "video", "codec_name": "hevc",
                "side_data_list": [{
                    "side_data_type": "DOVI configuration record",
                    "dv_profile": 5, "dv_bl_signal_compatibility_id": 0,
                    "rpu_present_flag": 1, "el_present_flag": 0
                }]
            }]
        });
        let p = parse_probe_json(&j);
        assert_eq!(p.dolby_vision.el_present, Some(false));
        assert_eq!(p.dolby_vision.bl_compat_id, Some(0));
        assert_eq!(p.hdr_format.as_deref(), Some("Dolby Vision · Profile 5"));

        // A record with nothing readable in it is still Dolby Vision, and
        // still gets named — but its facts stay empty, which is what tells
        // the backfill this row needs a real re-probe rather than a re-read.
        let j = json!({
            "streams": [{
                "codec_type": "video", "codec_name": "hevc",
                "side_data_list": [{ "side_data_type": "DOVI configuration record" }]
            }]
        });
        let p = parse_probe_json(&j);
        assert!(p.dolby_vision.is_empty());
        assert_eq!(p.hdr_format.as_deref(), Some("Dolby Vision"));

        // And a non-DV source carries no facts at all — `None` everywhere,
        // never a zero that would read as "the record said so".
        let j = json!({
            "streams": [{ "codec_type": "video", "codec_name": "hevc",
                          "color_transfer": "smpte2084" }]
        });
        assert!(parse_probe_json(&j).dolby_vision.is_empty());
    }

    /// The derived label is the label, byte for byte.
    ///
    /// It has to be. `hdr_format` is an input to `copy_video_args`, which
    /// feeds the fragment index's argv fingerprint, so a re-worded label
    /// re-keys every affected file's index and orphans what was built. The
    /// backfill compares before it writes for the same reason; this is what
    /// makes that comparison usually come out equal.
    ///
    /// It carries a second weight since the Dolby Vision columns became the
    /// authoritative half of that question: `copy_video_args` reads
    /// `bl_compat_id` first and this label only as a fallback, so the two must
    /// agree on which base layers are watchable. This test is what keeps the
    /// derivation honest, and the compatibility-id set in
    /// `transcode::dolby_vision_has_compatible_base` is what it has to stay
    /// honest against.
    #[test]
    fn the_derived_label_is_the_label_the_scan_used_to_write() {
        for (profile, compat, expected) in [
            (
                Some(7),
                Some(6),
                "Dolby Vision · Profile 7 (HDR10-compatible)",
            ),
            (
                Some(8),
                Some(1),
                "Dolby Vision · Profile 8 (HDR10-compatible)",
            ),
            (
                Some(7),
                Some(4),
                "Dolby Vision · Profile 7 (HLG-compatible)",
            ),
            (Some(5), Some(0), "Dolby Vision · Profile 5"),
            (Some(5), None, "Dolby Vision · Profile 5"),
            (Some(4), Some(2), "Dolby Vision · Profile 4"),
            (None, Some(6), "Dolby Vision (HDR10-compatible)"),
            (None, None, "Dolby Vision"),
        ] {
            let facts = DolbyVisionFacts {
                profile,
                bl_compat_id: compat,
                ..DolbyVisionFacts::default()
            };
            assert_eq!(
                dolby_vision_label(&facts),
                expected,
                "{profile:?}/{compat:?}"
            );
        }
    }

    #[test]
    fn hdr_format_plain_hdr10() {
        let j = json!({
            "streams": [{ "codec_type": "video", "codec_name": "hevc",
                          "color_transfer": "smpte2084" }]
        });
        assert_eq!(parse_probe_json(&j).hdr_format.as_deref(), Some("HDR10"));
    }

    #[test]
    fn detects_dolby_vision_via_side_data() {
        let j = json!({
            "streams": [{
                "codec_type": "video", "codec_name": "hevc",
                "side_data_list": [{ "side_data_type": "DOVI configuration record" }]
            }]
        });
        assert_eq!(parse_probe_json(&j).hdr.as_deref(), Some("dolby_vision"));
    }

    #[test]
    fn plain_sdr_has_no_hdr() {
        let j = json!({
            "format": { "duration": "1200.0" },
            "streams": [
                { "codec_type": "video", "codec_name": "h264", "width": 1920,
                  "height": 1080, "pix_fmt": "yuv420p" }
            ]
        });
        let p = parse_probe_json(&j);
        assert_eq!(p.hdr, None);
        assert_eq!(p.bit_depth, Some(8));
        assert!(p.audio_streams.is_empty());
    }

    #[test]
    fn skips_attached_cover_art() {
        let j = json!({
            "streams": [
                { "codec_type": "video", "codec_name": "mjpeg",
                  "disposition": { "attached_pic": 1 } },
                { "codec_type": "video", "codec_name": "h264", "width": 1280, "height": 720 }
            ]
        });
        let p = parse_probe_json(&j);
        assert_eq!(p.video_codec.as_deref(), Some("h264"));
        assert_eq!(p.width, Some(1280));
    }

    #[test]
    fn video_codec_tag_uses_first_non_attached_video() {
        let j = json!({
            "streams": [
                { "codec_type": "video", "codec_name": "mjpeg",
                  "codec_tag_string": "jpeg",
                  "disposition": { "attached_pic": 1 } },
                { "codec_type": "audio", "codec_name": "aac",
                  "codec_tag_string": "mp4a" },
                { "codec_type": "video", "codec_name": "hevc",
                  "codec_tag_string": "HeV1" },
                { "codec_type": "video", "codec_name": "hevc",
                  "codec_tag_string": "hvc1" }
            ]
        });
        assert_eq!(
            parse_probe_json(&j).video_codec_tag.as_deref(),
            Some("hev1")
        );
    }

    #[test]
    fn video_codec_tag_rejects_unknown_and_malformed_values() {
        for value in [
            Value::Null,
            json!(7),
            json!(""),
            json!("0000"),
            json!("hev"),
            json!("hevc1"),
            json!("hv-1"),
            json!("hév1"),
        ] {
            let j = json!({
                "streams": [{
                    "codec_type": "video",
                    "codec_name": "hevc",
                    "codec_tag_string": value
                }]
            });
            assert_eq!(parse_probe_json(&j).video_codec_tag, None, "{value}");
        }

        let missing = json!({
            "streams": [{ "codec_type": "video", "codec_name": "hevc" }]
        });
        assert_eq!(parse_probe_json(&missing).video_codec_tag, None);

        let valid_other = json!({
            "streams": [{
                "codec_type": "video",
                "codec_name": "h264",
                "codec_tag_string": "avc1"
            }]
        });
        assert_eq!(
            parse_probe_json(&valid_other).video_codec_tag.as_deref(),
            Some("avc1")
        );
    }

    /// The reference fault: an MP4 whose audio entry says `ac-3` while each
    /// sample carries an AC-3 core frame and an E-AC-3 dependent frame.
    /// ffprobe names the essence and still prints the container's label.
    #[test]
    fn audio_sample_entry_is_the_iso_bmff_label_beside_the_probed_codec() {
        let stream = json!({
            "codec_type": "audio", "codec_name": "eac3", "channels": 8,
            "codec_tag_string": "ac-3", "codec_tag": "0x332d6361"
        });
        let mp4 = json!({
            "format": { "format_name": "mov,mp4,m4a,3gp,3g2,mj2" },
            "streams": [stream.clone()]
        });
        let audio = &parse_probe_json(&mp4).audio_streams[0];
        assert_eq!(audio.codec, "eac3");
        assert_eq!(audio.sample_entry.as_deref(), Some("ac-3"));
        assert!(audio.sample_entry_contradiction().is_some());

        // The same key is not a sample entry anywhere else: Matroska has no
        // tag, MPEG-TS prints a registration descriptor, and a document with
        // no format object does not say what it is.
        for format in [
            Some("matroska,webm"),
            Some("mpegts"),
            Some("mp3"),
            Some("mpeg"),
            None,
        ] {
            let mut document = json!({ "streams": [stream.clone()] });
            if let Some(format) = format {
                document["format"] = json!({ "format_name": format });
            }
            assert_eq!(
                parse_probe_json(&document).audio_streams[0].sample_entry,
                None,
                "{format:?}"
            );
        }
    }

    #[test]
    fn audio_sample_entry_keeps_only_a_four_byte_label_in_its_own_case() {
        let entry = |value: Value| {
            let document = json!({
                "format": { "format_name": "mov,mp4,m4a,3gp,3g2,mj2" },
                "streams": [{
                    "codec_type": "audio", "codec_name": "aac",
                    "codec_tag_string": value
                }]
            });
            parse_probe_json(&document).audio_streams[0]
                .sample_entry
                .clone()
        };
        for label in ["mp4a", "ec-3", "ac-3", "fLaC", "Opus", ".mp3", "raw "] {
            assert_eq!(entry(json!(label)).as_deref(), Some(label));
        }
        for value in [
            Value::Null,
            json!(7),
            json!(""),
            json!("0000"),
            json!("[0][0][0][0]"),
            json!("ms[0]U"),
            json!("ac3"),
            json!("ec-3x"),
            json!("éc-3"),
            json!("ac\n3"),
        ] {
            assert_eq!(entry(value.clone()), None, "{value}");
        }
        // A stored row is read through the same rule.
        let stored: AudioStream = serde_json::from_value(json!({
            "index": 0, "codec": "eac3", "channels": 8, "language": null,
            "title": null, "default": true, "sample_entry": "not a label"
        }))
        .expect("stored audio stream");
        assert_eq!(stored.sample_entry, None);
        let legacy: AudioStream = serde_json::from_value(json!({
            "index": 0, "codec": "eac3", "channels": 8, "language": null,
            "title": null, "default": true
        }))
        .expect("legacy audio stream");
        assert_eq!(legacy.sample_entry, None);
        assert!(legacy.sample_entry_contradiction().is_none());
        assert!(!serde_json::to_string(&legacy)
            .expect("serialized")
            .contains("sample_entry"));
    }

    /// Only the measured pair is a contradiction.
    #[test]
    fn only_an_ac3_entry_over_eac3_essence_is_a_contradiction() {
        let stream = |codec: &str, entry: Option<&str>| AudioStream {
            codec: codec.to_owned(),
            sample_entry: entry.map(str::to_owned),
            ..AudioStream::default()
        };
        let fault = stream("eac3", Some("ac-3"))
            .sample_entry_contradiction()
            .expect("the measured fault");
        assert_eq!((fault.labelled, fault.carried), ("AC-3", "E-AC-3"));
        for (codec, entry) in [
            ("eac3", Some("ec-3")),
            ("eac3", None),
            ("ac3", Some("ac-3")),
            ("ac3", Some("ec-3")),
            ("aac", Some("mp4a")),
            ("dts", Some("mp4a")),
            ("truehd", Some("mlpa")),
        ] {
            assert_eq!(
                stream(codec, entry).sample_entry_contradiction(),
                None,
                "{codec} in {entry:?}"
            );
        }
    }

    #[test]
    fn a_separate_enhancement_track_is_never_the_catalogued_picture() {
        let base = serde_json::json!({"codec_type": "video", "codec_name": "hevc",
            "width": 3840, "height": 2160, "color_transfer": "smpte2084"});
        let enhancement = serde_json::json!({"codec_type": "video", "codec_name": "hevc",
            "width": 1920, "height": 1080, "color_transfer": "smpte2084",
            "side_data_list": [{"side_data_type": "DOVI configuration record",
                "dv_profile": 7, "rpu_present_flag": 1, "el_present_flag": 1,
                "bl_present_flag": 0, "dv_bl_signal_compatibility_id": 6}]});
        for (order, playable) in [
            ([&base, &enhancement], true),
            ([&enhancement, &base], false),
        ] {
            let mut streams = order.map(Clone::clone);
            for (index, stream) in streams.iter_mut().enumerate() {
                stream["index"] = index.into();
            }
            let document = serde_json::json!({ "streams": streams });
            let result = parse_probe_json(&document);
            assert_eq!((result.width, result.height), (Some(3840), Some(2160)));
            let stored: Value =
                serde_json::from_str(result.raw_json.as_deref().expect("document")).expect("JSON");
            if playable {
                assert_eq!(result.hdr.as_deref(), Some("dolby_vision"));
                assert_eq!(
                    result.hdr_format.as_deref(),
                    Some("Dolby Vision · Profile 7 (HDR10-compatible)")
                );
                assert_eq!(result.dolby_vision.profile, Some(7));
                assert_eq!(result.dolby_vision.el_present, Some(true));
                assert!(result.dolby_vision.in_band_only);
                assert_eq!(
                    stored[super::super::dv_layers::LAYERS_FIELD],
                    serde_json::json!({"base": 0, "enhancement": 1})
                );
                // A row catalogued before this was read gets the same facts
                // from its stored document and first frame, once.
                let read = PacketSampleRead {
                    frame: serde_json::json!({"frames": [{}]}),
                    graft: None,
                };
                let promotion =
                    promote_from_packet_sample(&document.to_string(), &read).expect("promotion");
                assert_eq!(promotion.field, super::super::dv_layers::LAYERS_FIELD);
                assert_eq!(promotion.dolby_vision, result.dolby_vision);
                assert_eq!(Some(promotion.hdr_format), result.hdr_format);
                assert!(!stored_document_may_carry_in_band_dolby_vision(
                    &stored.to_string()
                ));
            } else {
                // Every copy maps the first video stream, so an enhancement
                // layer in that place cannot be played with its base yet.
                assert_eq!(result.hdr.as_deref(), Some("hdr10"));
                assert!(result.dolby_vision.is_empty());
                assert_eq!(stored, document);
            }
        }
    }

    #[test]
    fn field_order_uses_the_first_playable_video_and_keeps_the_probe_token() {
        let j = json!({
            "streams": [
                { "codec_type": "video", "codec_name": "mjpeg",
                  "field_order": "progressive",
                  "disposition": { "attached_pic": 1 } },
                { "codec_type": "video", "codec_name": "mpeg2video",
                  "field_order": "tt" },
                { "codec_type": "video", "codec_name": "mpeg2video",
                  "field_order": "bb" }
            ]
        });
        let probe = parse_probe_json(&j);
        assert_eq!(probe.field_order.as_deref(), Some("tt"));
        assert_eq!(
            crate::domain::ScanType::from_field_order(probe.field_order.as_deref()),
            crate::domain::ScanType::Interlaced(crate::domain::FieldOrder::Tff)
        );
    }

    #[test]
    fn a_parsed_probe_without_a_field_order_reports_unknown_not_absent() {
        // HEVC: FFprobe omits `field_order` when the decoder left it unset.
        let hevc = json!({
            "streams": [
                { "codec_type": "video", "codec_name": "hevc", "width": 3840, "height": 2160 },
                { "codec_type": "audio", "codec_name": "eac3", "channels": 6 }
            ]
        });
        assert_eq!(
            parse_probe_json(&hevc).field_order.as_deref(),
            Some("unknown")
        );
        // Audio-only: no video stream to ask, still a probed row. This is the
        // token the stored-probe backfill has always written for these rows.
        let audio_only = json!({
            "streams": [ { "codec_type": "audio", "codec_name": "flac", "channels": 2 } ]
        });
        assert_eq!(
            parse_probe_json(&audio_only).field_order.as_deref(),
            Some("unknown")
        );
        // Cover art alone is not a playable video and does not lend its token.
        let cover_only = json!({
            "streams": [
                { "codec_type": "video", "codec_name": "mjpeg", "field_order": "progressive",
                  "disposition": { "attached_pic": 1 } }
            ]
        });
        assert_eq!(
            parse_probe_json(&cover_only).field_order.as_deref(),
            Some("unknown")
        );
        // An empty token is no token.
        let empty = json!({
            "streams": [ { "codec_type": "video", "codec_name": "h264", "field_order": "" } ]
        });
        assert_eq!(
            parse_probe_json(&empty).field_order.as_deref(),
            Some("unknown")
        );
        // And the decision reader is unchanged by the spelling.
        assert_eq!(
            crate::domain::ScanType::from_field_order(
                parse_probe_json(&hevc).field_order.as_deref()
            ),
            crate::domain::ScanType::from_field_order(None)
        );
    }

    #[test]
    fn stored_probe_recovery_agrees_with_the_scanner_token() {
        let stored = r#"{
            "streams": [
                {"codec_type":"video","codec_name":"mjpeg","field_order":"progressive","disposition":{"attached_pic":1}},
                {"codec_type":"video","codec_name":"mpeg2video","field_order":"tt"}
            ]
        }"#;
        assert_eq!(field_order_from_stored_probe(stored), "tt");
        for document in [
            r#"{"streams":[{"codec_type":"video","codec_name":"hevc"}]}"#,
            r#"{"streams":[{"codec_type":"audio","codec_name":"flac"}]}"#,
            r#"{"streams":[{"codec_type":"video","codec_name":"h264","field_order":"progressive"}]}"#,
        ] {
            let scanned = parse_probe_json(&serde_json::from_str(document).expect("json"));
            assert_eq!(
                Some(field_order_from_stored_probe(document)),
                scanned.field_order,
                "{document}"
            );
        }
        assert_eq!(field_order_from_stored_probe("not-json"), "unknown");
    }

    #[test]
    fn field_order_reader_is_conservative_for_every_probe_shape() {
        use crate::domain::{FieldOrder, ScanType};

        for (value, expected) in [
            (Some("progressive"), ScanType::Progressive),
            (Some("tt"), ScanType::Interlaced(FieldOrder::Tff)),
            (Some("bb"), ScanType::Interlaced(FieldOrder::Bff)),
            (Some("tb"), ScanType::Interlaced(FieldOrder::TffCoded)),
            (Some("bt"), ScanType::Interlaced(FieldOrder::BffCoded)),
            (Some("unknown"), ScanType::Unknown),
            (Some("future-token"), ScanType::Unknown),
            (None, ScanType::Unknown),
        ] {
            assert_eq!(ScanType::from_field_order(value), expected, "{value:?}");
        }
    }
}

#[cfg(test)]
mod namespace_tests {
    /// Every literal JSON path the store writes into or reads from
    /// `probe_json` is an FFprobe section or a root key in the application
    /// namespace. A graft written outside the namespace would make every
    /// held-source comparison of that title refuse an unchanged source.
    /// Paths built with `format!` resolve to the graft constants, which the
    /// comparison's own tests hold to the namespace.
    #[test]
    fn store_probe_writes_stay_in_the_application_namespace() {
        let mut pending = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/store")];
        let mut checked = 0;
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).expect("store sources") {
                let path = entry.expect("store entry").path();
                if path.is_dir() {
                    pending.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let source = std::fs::read_to_string(&path).expect("store source");
                // The M7 receipt SQL names its graft through a substituted
                // placeholder; check the key it actually resolves to.
                let source =
                    source.replace("__PROBE_KEY__", crate::transcode::dv_m7_receipt::PROBE_KEY);
                for (at, _) in source.match_indices("probe_json") {
                    let rest = source[at + "probe_json".len()..].trim_start();
                    let Some(rest) = rest.strip_prefix(',') else {
                        continue;
                    };
                    let Some(rest) = rest.trim_start().strip_prefix("'$.") else {
                        continue;
                    };
                    let key: String = rest
                        .chars()
                        .take_while(|c| {
                            c.is_ascii_alphanumeric() || *c == '_' || *c == '{' || *c == '}'
                        })
                        .collect();
                    if key.starts_with('{') {
                        continue;
                    }
                    assert!(
                    matches!(key.as_str(), "chapters" | "format" | "streams")
                        || key.starts_with(super::APPLICATION_FIELD_PREFIX),
                    "{}: probe_json path '$.{key}' is neither an FFprobe section nor an application graft",
                    path.display()
                );
                    checked += 1;
                }
            }
        }
        assert!(
            checked >= 20,
            "the scan found only {checked} literal probe_json paths"
        );
    }
}
