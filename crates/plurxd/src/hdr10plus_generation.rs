//! Scanning a Dolby Vision title into generated HDR10+ (E-3EDECE2CA6 AC-4).
//!
//! The scan's two reads are `plurx_core::transcode::hdr10plus_scan`'s: RPUs
//! by stream copy, in bounded spans merged by presentation time, then one
//! streamed decode of the base-layer picture folded frame by frame into
//! per-shot statistics. The result is recorded per file by the catalogue walk
//! in `state.rs`, fenced to the file identity it read.
use std::collections::BTreeMap;
use std::path::Path;

use plurx_core::domain::MediaFile;
use plurx_core::hdr10plus_gen::ShotMark;
use plurx_core::transcode::hdr10plus_scan::{
    parse_rpu_listing, proxy_decode_args, proxy_size, rpu_marks, GeneratedShot, GenerationScan,
};
use plurx_core::transcode::vod_hdr10plus::metadata_span_reads;
use plurx_core::transcode::VodSourceClock;
use tokio::io::AsyncReadExt;

/// What the Activity page calls the scan's children.
pub(crate) const ACTIVITY: &str = "HDR10+ generation scan of a Dolby Vision title";

/// Film seconds one RPU read covers.
const RPU_SPAN_SECONDS: f64 = 600.0;
/// One span's listing: two short lines per picture.
const RPU_LISTING_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// One span's RPUs: well under 2 KiB a picture.
const RPU_PAYLOAD_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// An RPU read that delivers nothing for this long has stalled. A slow disk
/// that keeps delivering is let finish: the wall clock alone once stopped
/// every span of a title on a busy disk at the same place, every walk.
const RPU_READ_STALL: std::time::Duration = std::time::Duration::from_secs(120);
/// However it is doing, one span's read ends after this: six times the film
/// time it covers.
const RPU_READ_CEILING: std::time::Duration =
    std::time::Duration::from_secs(6 * RPU_SPAN_SECONDS as u64);

/// The absolute index of the file's first video stream, from its probe.
pub(crate) fn video_stream_index(probe_json: &str) -> Option<usize> {
    let document: serde_json::Value = serde_json::from_str(probe_json).ok()?;
    document["streams"]
        .as_array()?
        .iter()
        .find(|stream| {
            stream["codec_type"].as_str() == Some("video")
                && stream["disposition"]["attached_pic"].as_i64() != Some(1)
        })
        .and_then(|stream| stream["index"].as_u64())
        .map(|index| index as usize)
}

/// Why a scan produced no shots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScanError {
    /// A verdict about the file itself: recorded, and not retried until the
    /// file or the generation version changes.
    Title(String),
    /// A fault of this attempt (an I/O or process failure, a cancellation):
    /// nothing is recorded, and a later walk tries again.
    Transient(String),
    /// The storage under the title stopped delivering: a read stalled or
    /// overran its ceiling. Nothing is recorded, and the walk leaves that
    /// device alone for a while rather than starting another title on it.
    Starved(String),
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Title(why) | Self::Transient(why) | Self::Starved(why) => f.write_str(why),
        }
    }
}

fn verdict(why: impl Into<String>) -> ScanError {
    ScanError::Title(why.into())
}

fn transient(why: impl Into<String>) -> ScanError {
    ScanError::Transient(why.into())
}

/// How long a device whose reads starved is left alone: no title on it is
/// started until then, so a saturated disk is not handed the next title.
const DEVICE_BACK_OFF: std::time::Duration = std::time::Duration::from_secs(1800);

/// What a back-off holds, on this node: a filesystem device (`st_dev`),
/// one mount, one NFS export. A title's own retries are its job's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Held {
    Device(u64),
}

/// Until when, and for a device the disk's name and why.
struct Hold {
    until: std::time::Instant,
    disk: String,
    why: String,
}

type Holds = std::collections::HashMap<Held, Hold>;

fn back_offs() -> &'static std::sync::Mutex<Holds> {
    static BACK_OFFS: std::sync::OnceLock<std::sync::Mutex<Holds>> = std::sync::OnceLock::new();
    BACK_OFFS.get_or_init(Default::default)
}

fn hold(held: Held, for_: std::time::Duration, disk: &str, why: &str) {
    let mut holds = back_offs().lock().expect("HDR10+ back-offs");
    let now = std::time::Instant::now();
    holds.retain(|_, hold| hold.until > now);
    holds.insert(
        held,
        Hold {
            until: now + for_,
            disk: disk.to_owned(),
            why: why.to_owned(),
        },
    );
}

fn holding(held: Held) -> bool {
    back_offs()
        .lock()
        .expect("HDR10+ back-offs")
        .get(&held)
        .is_some_and(|hold| hold.until > std::time::Instant::now())
}

/// Leave a device alone after a read on it starved, on this node. `disk`
/// and `why` are for the Activity page.
pub(crate) fn back_off_device(device: u64, disk: &str, why: &str) {
    hold(Held::Device(device), DEVICE_BACK_OFF, disk, why);
}

/// Let a device be read again now: the operator's "Retry now".
pub(crate) fn release_disk(disk: &str) -> bool {
    let mut holds = back_offs().lock().expect("HDR10+ back-offs");
    let before = holds.len();
    holds.retain(|Held::Device(_), hold| hold.disk != disk);
    holds.len() != before
}

/// Whether a device is still left alone.
pub(crate) fn device_backing_off(device: u64) -> bool {
    holding(Held::Device(device))
}

/// A title file's identity as the walk fences it (size, mtime in seconds,
/// as `scan::file_stat` reads them) and the device it is on.
pub(crate) async fn title_identity(path: &Path) -> std::io::Result<((i64, i64), u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = tokio::fs::metadata(path).await?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Ok(((meta.len() as i64, mtime), meta.dev()))
}

/// A decode that delivers no frame for this long has stalled.
const PIXEL_READ_STALL: std::time::Duration = std::time::Duration::from_secs(120);

/// A scan's RPU spans, kept on this node as they finish, so a scan that is
/// interrupted (a starved disk, a restart, a lost lease) resumes at its next
/// span instead of reading the title again from the start.
///
/// The file is append-only: each finished span appends its pictures and then
/// a `done` line, and a load keeps only what a `done` line closed, so a write
/// cut short by a crash costs that span and nothing more. It is fenced to the
/// title's identity and the scan version, and it is node-local scratch: a
/// scan that moves to another node starts over there, which is correct, only
/// slower.
pub(crate) struct Resume {
    path: std::path::PathBuf,
    fence: String,
}

/// What a [`Resume`] file held.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Resumed {
    /// The next span to read.
    pub(crate) next_span: u32,
    pub(crate) time_base: Option<(u32, u32)>,
    pub(crate) pictures: BTreeMap<i64, Option<ShotMark>>,
}

const RESUME_MAGIC: &str = "plurx-hdr10plus-scan-progress 1";

impl Resume {
    pub(crate) fn new(dir: &Path, file_id: i64, size: i64, mtime: i64, version: &str) -> Self {
        Self {
            path: dir.join(format!("{file_id}.progress")),
            fence: format!("{file_id} {size} {mtime} {version}"),
        }
    }

    /// What earlier attempts finished, or nothing for a missing, foreign or
    /// damaged file.
    pub(crate) async fn load(&self) -> Resumed {
        let Ok(text) = tokio::fs::read_to_string(&self.path).await else {
            return Resumed::default();
        };
        Self::parse(&text, &self.fence).unwrap_or_default()
    }

    fn parse(text: &str, fence: &str) -> Option<Resumed> {
        let mut lines = text.lines();
        if lines.next()? != RESUME_MAGIC || lines.next()? != fence {
            return None;
        }
        let mut done = Resumed::default();
        let mut pending = Vec::new();
        let mut pending_base = None;
        for line in lines {
            let mut fields = line.split(' ');
            match fields.next()? {
                "base" => {
                    let num = fields.next()?.parse().ok()?;
                    let den = fields.next()?.parse().ok()?;
                    pending_base = Some((num, den));
                }
                "p" => {
                    let pts: i64 = fields.next()?.parse().ok()?;
                    let mark = match fields.next()? {
                        "-" => None,
                        refresh => {
                            let refresh = refresh == "1";
                            let level1 = match fields.next()? {
                                "-" => None,
                                min => Some((
                                    min.parse().ok()?,
                                    fields.next()?.parse().ok()?,
                                    fields.next()?.parse().ok()?,
                                )),
                            };
                            Some(ShotMark { level1, refresh })
                        }
                    };
                    pending.push((pts, mark));
                }
                "done" => {
                    let span: u32 = fields.next()?.parse().ok()?;
                    if span != done.next_span {
                        return Some(done);
                    }
                    if done.time_base.is_none() {
                        done.time_base = pending_base;
                    }
                    pending_base = None;
                    for (pts, mark) in pending.drain(..) {
                        merge_picture(&mut done.pictures, pts, mark);
                    }
                    done.next_span = span + 1;
                }
                _ => return Some(done),
            }
        }
        Some(done)
    }

    fn span_text(
        &self,
        span: u32,
        time_base: (u32, u32),
        pictures: &[(i64, Option<ShotMark>)],
    ) -> String {
        use std::fmt::Write;
        let mut text = String::new();
        if span == 0 {
            let _ = writeln!(text, "{RESUME_MAGIC}\n{}", self.fence);
        }
        let _ = writeln!(text, "base {} {}", time_base.0, time_base.1);
        for (pts, mark) in pictures {
            match mark {
                None => {
                    let _ = writeln!(text, "p {pts} -");
                }
                Some(ShotMark { level1, refresh }) => {
                    let refresh = u8::from(*refresh);
                    match level1 {
                        None => {
                            let _ = writeln!(text, "p {pts} {refresh} -");
                        }
                        Some((min, max, avg)) => {
                            let _ = writeln!(text, "p {pts} {refresh} {min} {max} {avg}");
                        }
                    }
                }
            }
        }
        let _ = writeln!(text, "done {span}");
        text
    }

    /// Record a finished span. Span 0 starts the file over.
    async fn finish_span(
        &self,
        span: u32,
        time_base: (u32, u32),
        pictures: &[(i64, Option<ShotMark>)],
    ) -> std::io::Result<()> {
        use tokio::io::AsyncWriteExt;
        if let Some(dir) = self.path.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        let text = self.span_text(span, time_base, pictures);
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(span != 0)
            .truncate(span == 0)
            .open(&self.path)
            .await?;
        file.write_all(text.as_bytes()).await?;
        file.flush().await
    }

    /// Forget the scan: it finished, or its title was judged.
    pub(crate) async fn clear(&self) {
        let _ = tokio::fs::remove_file(&self.path).await;
    }
}

/// Merge one picture's mark: the first readable mark for a presentation time
/// wins, as spans that overlap at their edges read some pictures twice.
fn merge_picture(pictures: &mut BTreeMap<i64, Option<ShotMark>>, pts: i64, mark: Option<ShotMark>) {
    let slot = pictures.entry(pts).or_insert(None);
    if slot.is_none() {
        *slot = mark;
    }
}

/// Progress no walk has touched for this long belongs to a title that was
/// replaced, removed or moved to another node's scans: it is dropped.
const RESUME_ABANDONED: std::time::Duration = std::time::Duration::from_secs(14 * 24 * 3600);

/// Drop abandoned progress files under `dir`.
pub(crate) async fn prune_progress(dir: &Path) {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let stale = entry
            .metadata()
            .await
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > RESUME_ABANDONED);
        if stale {
            let _ = tokio::fs::remove_file(entry.path()).await;
        }
    }
}

/// The mount a path is under, as people know it: an NFS export's
/// `server:/export`, else the mount point. Empty when it cannot be told.
pub(crate) fn mount_of(path: &Path) -> String {
    let Ok(mounts) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return String::new();
    };
    mount_in(&mounts, path)
}

fn mount_in(mountinfo: &str, path: &Path) -> String {
    let mut best: Option<(usize, String)> = None;
    for line in mountinfo.lines() {
        // id parent major:minor root mount-point options... - fstype source super-options
        let Some((before, after)) = line.split_once(" - ") else {
            continue;
        };
        let Some(point) = before.split(' ').nth(4) else {
            continue;
        };
        let point = point.replace("\\040", " ");
        if !path.starts_with(&point) {
            continue;
        }
        let mut tail = after.split(' ');
        let fstype = tail.next().unwrap_or_default();
        let source = tail.next().unwrap_or_default();
        let shown = if fstype.starts_with("nfs") || fstype.starts_with("fuse.glusterfs") {
            source.to_owned()
        } else {
            point.clone()
        };
        if best.as_ref().is_none_or(|(len, _)| point.len() > *len) {
            best = Some((point.len(), shown));
        }
    }
    best.map(|(_, shown)| shown).unwrap_or_default()
}

/// Where the scan running on this node is, for the Activity page.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ScanStatus {
    /// The durable job the scan runs as, for the page's Stop.
    pub(crate) job_id: String,
    pub(crate) file_id: i64,
    pub(crate) title: String,
    /// The device the title is on, as `st_dev`.
    pub(crate) device: u64,
    /// The mount the title is under, for people.
    pub(crate) disk: String,
    pub(crate) spans_done: u32,
    pub(crate) spans: u32,
    /// The span this attempt resumed at; 0 for a fresh scan.
    pub(crate) resumed_from: u32,
    /// "rpu" while spans are read, "pixels" during the decode.
    pub(crate) step: &'static str,
    pub(crate) started_ms: i64,
}

fn current_scan() -> &'static std::sync::Mutex<Option<ScanStatus>> {
    static CURRENT: std::sync::OnceLock<std::sync::Mutex<Option<ScanStatus>>> =
        std::sync::OnceLock::new();
    CURRENT.get_or_init(Default::default)
}

/// The scan running on this node, if any.
pub(crate) fn scan_status() -> Option<ScanStatus> {
    current_scan().lock().expect("HDR10+ scan status").clone()
}

pub(crate) fn set_scan_status(status: Option<ScanStatus>) {
    *current_scan().lock().expect("HDR10+ scan status") = status;
}

fn update_scan_status(update: impl FnOnce(&mut ScanStatus)) {
    if let Some(status) = current_scan().lock().expect("HDR10+ scan status").as_mut() {
        update(status);
    }
}

/// A disk this node's scan is leaving alone, for the Activity page.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DiskWait {
    pub(crate) disk: String,
    pub(crate) why: String,
    /// When reads are tried again, in Unix milliseconds.
    pub(crate) retry_at_ms: i64,
}

/// Disks this node is leaving alone.
pub(crate) fn disk_waits() -> Vec<DiskWait> {
    let now = std::time::Instant::now();
    let wall = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |at| at.as_millis() as i64);
    let mut waits: Vec<DiskWait> = back_offs()
        .lock()
        .expect("HDR10+ back-offs")
        .iter()
        .filter_map(|(held, hold)| match held {
            Held::Device(_) if hold.until > now => Some(DiskWait {
                disk: hold.disk.clone(),
                why: hold.why.clone(),
                retry_at_ms: wall + hold.until.duration_since(now).as_millis() as i64,
            }),
            Held::Device(_) => None,
        })
        .collect();
    waits.sort_by(|a, b| a.disk.cmp(&b.disk));
    waits
}

/// Opens the title for one read. Each child gets its own input, so a held
/// source's budget meters every read and is released when the child is
/// reaped.
pub(crate) trait TitleSource: Send + Sync {
    fn open(
        &self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpenedTitle, ScanError>> + Send + '_>,
    >;
}

/// One read's view of the title: the URL the child reads, and the input
/// that serves it, closed once the child is done.
pub(crate) struct OpenedTitle {
    pub(crate) url: String,
    pub(crate) input: Option<crate::source_input::SourceInput>,
}

impl OpenedTitle {
    async fn close(self) {
        if let Some(input) = self.input {
            let _ = input.close_and_wait().await;
        }
    }
}

/// The title's path read directly, for tests of the scan alone.
#[cfg(test)]
pub(crate) struct PathSource<'a>(pub(crate) &'a Path);

#[cfg(test)]
impl TitleSource for PathSource<'_> {
    fn open(
        &self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpenedTitle, ScanError>> + Send + '_>,
    > {
        Box::pin(async move {
            Ok(OpenedTitle {
                url: self.0.to_string_lossy().into_owned(),
                input: None,
            })
        })
    }
}

/// The facts of the title a scan reads.
pub(crate) struct ScanTitle<'a> {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) duration_ms: i64,
    pub(crate) probe_json: &'a str,
}

impl<'a> ScanTitle<'a> {
    pub(crate) fn of(file: &'a MediaFile, probe_json: &'a str) -> Self {
        Self {
            width: u32::try_from(file.width.unwrap_or(0)).unwrap_or(0),
            height: u32::try_from(file.height.unwrap_or(0)).unwrap_or(0),
            duration_ms: file.duration_ms.unwrap_or(0),
            probe_json,
        }
    }
}

/// Scan one title: its shots in the source stream's time base.
pub(crate) async fn scan_title(
    program: &Path,
    title: ScanTitle<'_>,
    source: &dyn TitleSource,
    runtime_cache: &Path,
    resume: Option<&Resume>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<((u32, u32), Vec<GeneratedShot>), ScanError> {
    let stream = video_stream_index(title.probe_json)
        .ok_or_else(|| verdict("the probe names no video stream"))?;
    let size = proxy_size(title.width, title.height)
        .ok_or_else(|| verdict("the title has no picture size"))?;
    if title.duration_ms <= 0 {
        return Err(verdict("the title has no duration"));
    }
    let duration = title.duration_ms as f64 / 1_000.0;

    // 0. A title with HDR10+ of its own carries that, never a generated
    // message: the scan labels a Dolby Vision title by its Dolby Vision
    // profile, so its own HDR10+ is looked for here.
    let own = |url: &str| {
        plurx_core::transcode::vod_hdr10plus::hdr10plus_span_reads(
            url,
            plurx_core::transcode::vod_hdr10plus::Hdr10PlusCodec::Hevc,
            VodSourceClock::ReportedOrigin(0),
            stream,
            0.0,
            plurx_core::transcode::vod_hdr10plus::HDR10PLUS_SPAN_SECONDS,
        )
    };
    let own_listing = read(
        program,
        source,
        |url| own(url).listing,
        runtime_cache,
        cancel,
        RPU_LISTING_MAX_BYTES,
    )
    .await?;
    let own_payloads = read(
        program,
        source,
        |url| own(url).payloads,
        runtime_cache,
        cancel,
        RPU_PAYLOAD_MAX_BYTES,
    )
    .await?;
    let carries_own = tokio::task::spawn_blocking(move || {
        let listing = plurx_core::transcode::vod_hdr10plus::parse_hdr10plus_listing(
            &String::from_utf8_lossy(&own_listing),
        )?;
        plurx_core::transcode::vod_hdr10plus::assemble_hdr10plus_span(
            plurx_core::transcode::vod_hdr10plus::Hdr10PlusCodec::Hevc,
            &listing,
            &own_payloads,
        )
        .map(|timeline| timeline.frozen().carrying() > 0)
    })
    .await
    .map_err(|error| transient(error.to_string()))?
    .map_err(verdict)?;
    if carries_own {
        return Err(verdict("the title carries HDR10+ of its own"));
    }

    // 1. RPUs, span by span, merged by presentation time, resuming after
    // the spans an earlier attempt finished.
    let spans = (duration / RPU_SPAN_SECONDS).ceil().max(1.0) as u32;
    let resumed = match resume {
        Some(resume) => resume.load().await,
        None => Resumed::default(),
    };
    let mut span = resumed.next_span.min(spans);
    let mut time_base = resumed.time_base;
    let mut pictures = resumed.pictures;
    update_scan_status(|status| {
        status.spans = spans;
        status.spans_done = span;
        status.resumed_from = span;
    });
    while span < spans {
        let start = f64::from(span) * RPU_SPAN_SECONDS;
        if cancel.is_cancelled() {
            return Err(transient("cancelled"));
        }
        let reads = |url: &str| {
            metadata_span_reads(
                url,
                "hevc_mp4toannexb,filter_units=pass_types=62",
                VodSourceClock::ReportedOrigin(0),
                stream,
                start,
                RPU_SPAN_SECONDS,
            )
        };
        let listing = read(
            program,
            source,
            |url| reads(url).listing,
            runtime_cache,
            cancel,
            RPU_LISTING_MAX_BYTES,
        )
        .await?;
        let payloads = read(
            program,
            source,
            |url| reads(url).payloads,
            runtime_cache,
            cancel,
            RPU_PAYLOAD_MAX_BYTES,
        )
        .await?;
        // Parsing a span's listing and RPUs is CPU work: off the runtime.
        let (listing, span_pictures, marks) = tokio::task::spawn_blocking(move || {
            let listing = parse_rpu_listing(&String::from_utf8_lossy(&listing))?;
            let (pictures, marks) = rpu_marks(&listing, &payloads)?;
            Ok::<_, String>((listing, pictures, marks))
        })
        .await
        .map_err(|error| transient(error.to_string()))?
        .map_err(verdict)?;
        match time_base {
            None => time_base = Some(listing.time_base),
            Some(base) if base != listing.time_base && !listing.pictures.is_empty() => {
                return Err(verdict("the RPU spans disagree on the time base"));
            }
            Some(_) => {}
        }
        let span_pictures: Vec<(i64, Option<ShotMark>)> =
            span_pictures.into_iter().zip(marks).collect();
        if let Some(resume) = resume {
            // Losing the record costs a re-read later, never the scan.
            if let Err(error) = resume
                .finish_span(span, listing.time_base, &span_pictures)
                .await
            {
                tracing::warn!(%error, span, "HDR10+ generation: keeping scan progress");
            }
        }
        for (pts, mark) in span_pictures {
            merge_picture(&mut pictures, pts, mark);
        }
        span += 1;
        update_scan_status(|status| status.spans_done = span);
    }
    update_scan_status(|status| status.step = "pixels");
    let time_base = time_base.ok_or_else(|| verdict("the title has no pictures"))?;
    let (pictures, marks): (Vec<i64>, Vec<Option<ShotMark>>) = pictures.into_iter().unzip();
    if marks.iter().all(Option::is_none) {
        return Err(verdict("no picture carries a readable Dolby Vision RPU"));
    }

    // 2. Pixels, streamed and folded into shots.
    let mut scan = GenerationScan::new(pictures, &marks, size);
    let opened = source.open().await?;
    let spawned = plurx_core::process::source_lifetime::mediated_spawn(|| {
        crate::producer_spawn::spawn(
            program,
            &proxy_decode_args(&opened.url, stream, size),
            crate::producer_spawn::SpawnOptions {
                runtime_cache,
                progress: crate::producer_spawn::Progress::None,
                descriptors: crate::producer_spawn::Descriptors::default(),
                env: &[],
                work: crate::process_control::ChildWork::background(ACTIVITY),
            },
        )
    })
    .map_err(transient);
    let spawned = match spawned {
        Ok(spawned) => spawned,
        Err(error) => {
            opened.close().await;
            return Err(error);
        }
    };
    let crate::producer_spawn::Spawned {
        mut child,
        child_job,
        mut stdout,
        stderr,
    } = spawned;
    let diagnostics = tokio::spawn(crate::ffmpeg::drain_diagnostics(stderr));
    let frame_bytes = scan.frame_bytes();
    let mut frame = vec![0u8; frame_bytes];
    let outcome: Result<GenerationScan, ScanError> = async move {
        loop {
            let mut filled = 0;
            while filled < frame_bytes {
                // Each read has its stall time, counting only time the scan
                // was let run: a pause for playback is not a slow disk.
                let nothing = std::sync::atomic::AtomicU64::new(0);
                let read = tokio::select! {
                    read = stdout.read(&mut frame[filled..]) => read.map_err(|e| transient(e.to_string()))?,
                    _ = crate::ffmpeg::quiet_while_running(PIXEL_READ_STALL, None, &nothing) => {
                        return Err(ScanError::Starved("the pixel read stalled".into()));
                    }
                    _ = cancel.cancelled() => return Err(transient("cancelled")),
                };
                if read == 0 {
                    break;
                }
                filled += read;
            }
            if filled == 0 {
                return Ok(scan);
            }
            if filled < frame_bytes {
                return Err(transient("the pixel read ended inside a frame"));
            }
            let (returned_scan, returned_frame, pushed) = tokio::task::spawn_blocking(move || {
                let pushed = scan.push_frame(&frame);
                (scan, frame, pushed)
            })
            .await
            .map_err(|e| transient(e.to_string()))?;
            scan = returned_scan;
            frame = returned_frame;
            pushed.map_err(verdict)?;
        }
    }
    .await;
    if outcome.is_err() {
        let _ = child.start_kill();
    }
    let status = child.wait().await.map_err(|e| transient(e.to_string()));
    drop(child_job);
    opened.close().await;
    let status = status?;
    let diagnostics = diagnostics.await.unwrap_or_default();
    let scan = outcome?;
    if !status.success() {
        return Err(transient(format!(
            "the pixel read exited {status}: {diagnostics}"
        )));
    }
    let shots = tokio::task::spawn_blocking(move || scan.finish())
        .await
        .map_err(|e| transient(e.to_string()))?
        .map_err(verdict)?;
    Ok((time_base, shots))
}

/// One RPU read through its own input: `args` builds the child's arguments
/// from the URL it reads.
///
/// The future is built outside the caller's polling frame. It holds a bounded
/// child read, and a scan awaits several of them in a row; built inline,
/// unoptimized builds lay each out in the scan's own frame, and the scan
/// overflowed an 8 MiB test stack. Boxing it here keeps the scan, and the
/// stack that polls it, small, as the HLS segment path boxes its own.
#[inline(never)]
fn read<'a>(
    program: &'a Path,
    source: &'a dyn TitleSource,
    args: impl FnOnce(&str) -> Vec<String> + Send + 'a,
    runtime_cache: &'a Path,
    cancel: &'a tokio_util::sync::CancellationToken,
    max_bytes: u64,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, ScanError>> + Send + 'a>> {
    Box::pin(read_unboxed(
        program,
        source,
        args,
        runtime_cache,
        cancel,
        max_bytes,
    ))
}

async fn read_unboxed(
    program: &Path,
    source: &dyn TitleSource,
    args: impl FnOnce(&str) -> Vec<String>,
    runtime_cache: &Path,
    cancel: &tokio_util::sync::CancellationToken,
    max_bytes: u64,
) -> Result<Vec<u8>, ScanError> {
    let opened = source.open().await?;
    let mut command = tokio::process::Command::new(program);
    command.args(args(&opened.url));
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, runtime_cache);
    let output = plurx_core::process::source_lifetime::mediated(
        crate::ffmpeg::bounded_command_output_progressing(
            command,
            RPU_READ_STALL,
            RPU_READ_CEILING,
            max_bytes,
            "HDR10+ generation RPU read",
            Some(cancel),
            crate::process_control::ChildWork::background(ACTIVITY),
        ),
    )
    .await;
    opened.close().await;
    output
        .map(|output| output.stdout)
        .map_err(|stop| match stop {
            crate::ffmpeg::CaptureStop::Starved(why) => ScanError::Starved(why),
            crate::ffmpeg::CaptureStop::Failed(why) => transient(why),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real title with real Dolby Vision RPUs on every picture, through
    /// both reads: every shot's message is valid ST 2094-40, the shots tile
    /// the title, and the pictures' statistics are real (not empty).
    #[tokio::test]
    async fn a_dolby_vision_title_scans_into_valid_per_shot_messages() {
        use plurx_core::testfixtures;
        testfixtures::require_ffmpeg();
        let stream = testfixtures::with_dolby_vision_rpus(&testfixtures::pipe("open-gop"));
        let path = testfixtures::fixture_dir()
            .join(format!("hdr10plus-gen-dv-{}.mp4", std::process::id()));
        std::fs::write(&path, &stream).expect("fixture");
        let probe = testfixtures::run(
            std::process::Command::new(testfixtures::ffprobe())
                .args(["-v", "error", "-show_streams", "-of", "json"])
                .arg(&path),
        );
        let probe = String::from_utf8(probe).expect("utf-8 probe");
        let program = std::path::PathBuf::from(testfixtures::ffmpeg());
        let scanned = scan_title(
            &program,
            ScanTitle {
                width: 640,
                height: 360,
                duration_ms: 12_000,
                probe_json: &probe,
            },
            &PathSource(&path),
            &std::env::temp_dir(),
            None,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
        std::fs::remove_file(&path).ok();
        let (time_base, shots) = scanned.expect("the title scans");
        assert!(time_base.1 > 0);
        assert!(!shots.is_empty());
        for shot in &shots {
            assert!(plurx_core::fmp4::is_st2094_40(&shot.payload));
            assert!(shot.end_pts > shot.first_pts);
            // average_maxrgb (17 bits after 89 bits of header and MaxSCL) is
            // not zero for a lit picture: the decode reached the statistics.
            assert!(shot.payload.iter().skip(8).any(|byte| *byte != 0));
        }
        for pair in shots.windows(2) {
            assert_eq!(pair[0].end_pts, pair[1].first_pts);
        }
    }

    /// The scan runs as a background job on a Tokio worker (2 MiB stack). Its
    /// future, built without being polled, must stay small enough that the
    /// stack polling it fits that worker in an unoptimized build.
    #[test]
    fn a_scan_future_fits_a_normal_worker_stack() {
        let path = std::path::PathBuf::from("/nonexistent");
        let source = PathSource(&path);
        let cache = std::env::temp_dir();
        let cancel = tokio_util::sync::CancellationToken::new();
        let program = std::path::PathBuf::from("ffmpeg");
        let scan = scan_title(
            &program,
            ScanTitle {
                width: 640,
                height: 360,
                duration_ms: 1_000,
                probe_json: "{}",
            },
            &source,
            &cache,
            None,
            &cancel,
        );
        let read = read(&program, &source, |_| Vec::new(), &cache, &cancel, 1);
        let ceiling = 64 * 1024;
        let (scan, read) = (std::mem::size_of_val(&scan), std::mem::size_of_val(&read));
        assert!(scan < ceiling, "scan future is {scan} bytes");
        assert!(read < ceiling, "read future is {read} bytes");
    }

    /// A Dolby Vision title that carries HDR10+ of its own (a hybrid) is
    /// never scanned: its own messages are what a stripped copy passes on.
    #[tokio::test]
    async fn a_title_with_hdr10plus_of_its_own_is_never_generated() {
        use plurx_core::testfixtures;
        testfixtures::require_ffmpeg();
        let own = std::fs::read(testfixtures::hdr10plus_source()).expect("HDR10+ fixture");
        let stream = testfixtures::with_dolby_vision_rpus(&own);
        let path = testfixtures::fixture_dir()
            .join(format!("hdr10plus-gen-hybrid-{}.mp4", std::process::id()));
        std::fs::write(&path, &stream).expect("fixture");
        let probe = testfixtures::run(
            std::process::Command::new(testfixtures::ffprobe())
                .args(["-v", "error", "-show_streams", "-of", "json"])
                .arg(&path),
        );
        let probe = String::from_utf8(probe).expect("utf-8 probe");
        let scanned = scan_title(
            &std::path::PathBuf::from(testfixtures::ffmpeg()),
            ScanTitle {
                width: 640,
                height: 360,
                duration_ms: 12_000,
                probe_json: &probe,
            },
            &PathSource(&path),
            &std::env::temp_dir(),
            None,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
        std::fs::remove_file(&path).ok();
        assert_eq!(
            scanned.map(|_| ()),
            Err(ScanError::Title(
                "the title carries HDR10+ of its own".into()
            ))
        );
    }

    /// Finished spans survive an interruption: a resume reads back exactly
    /// what each closed span merged, a span cut short by a crash is dropped,
    /// and a file for another identity or version is ignored.
    #[tokio::test]
    async fn finished_spans_resume_and_an_unfinished_one_is_dropped() {
        let dir = std::env::temp_dir().join(format!("hdr10plus-resume-{}", std::process::id()));
        let resume = Resume::new(&dir, 7, 1000, 55, "v1");
        let marked = Some(ShotMark {
            level1: Some((1, 2000, 300)),
            refresh: true,
        });
        let bare = Some(ShotMark {
            level1: None,
            refresh: false,
        });
        resume
            .finish_span(0, (1, 24000), &[(0, marked), (1001, None)])
            .await
            .expect("span 0");
        resume
            .finish_span(1, (1, 24000), &[(1001, bare), (2002, bare)])
            .await
            .expect("span 1");
        let resumed = resume.load().await;
        assert_eq!(resumed.next_span, 2);
        assert_eq!(resumed.time_base, Some((1, 24000)));
        // The first readable mark for a time wins, as in a straight scan.
        assert_eq!(
            resumed.pictures.into_iter().collect::<Vec<_>>(),
            vec![(0, marked), (1001, bare), (2002, bare)]
        );

        // A span cut short (no `done` line) is not resumed from.
        let path = dir.join("7.progress");
        let mut text = std::fs::read_to_string(&path).expect("progress");
        text.push_str("base 1 24000\np 3003 1 -\n");
        std::fs::write(&path, &text).expect("torn write");
        assert_eq!(resume.load().await.next_span, 2);

        // Another identity or version starts over.
        assert_eq!(
            Resume::new(&dir, 7, 1001, 55, "v1").load().await,
            Resumed::default()
        );
        assert_eq!(
            Resume::new(&dir, 7, 1000, 55, "v2").load().await,
            Resumed::default()
        );

        resume.clear().await;
        assert_eq!(resume.load().await, Resumed::default());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_title_is_shown_by_the_export_it_is_on() {
        let mountinfo = "22 1 0:21 / / rw - ext4 /dev/sda1 rw\n\
            90 22 0:50 / /mnt/media rw - nfs4 nas:/media rw\n\
            91 90 0:51 / /mnt/media/20t rw - nfs4 nas:/20T rw\n";
        assert_eq!(
            mount_in(mountinfo, Path::new("/mnt/media/20t/tv/a.mkv")),
            "nas:/20T"
        );
        assert_eq!(
            mount_in(mountinfo, Path::new("/mnt/media/film/b.mkv")),
            "nas:/media"
        );
        assert_eq!(mount_in(mountinfo, Path::new("/srv/c.mkv")), "/");
    }

    /// A starved device is left alone on its own: titles on other devices,
    /// and other devices, are not held by it.
    #[test]
    fn a_device_back_off_holds_only_that_device() {
        let device = u64::MAX - u64::from(std::process::id());
        assert!(!device_backing_off(device));
        back_off_device(device, "nas:/test", "stalled");
        assert!(device_backing_off(device));
        assert!(disk_waits().iter().any(|wait| wait.disk == "nas:/test"));
        assert!(release_disk("nas:/test"));
        assert!(!device_backing_off(device));
        back_off_device(device, "nas:/test", "stalled");
        assert!(!device_backing_off(device - 1));
    }

    /// A child that keeps writing slowly outlives the stall time; one that
    /// writes nothing is stopped at it, and the stop says it starved.
    #[tokio::test]
    async fn a_progressing_read_outlives_its_stall_time_and_a_silent_one_starves() {
        let stall = std::time::Duration::from_secs(2);
        let ceiling = std::time::Duration::from_secs(60);
        let mut slow = tokio::process::Command::new("sh");
        slow.args(["-c", "for i in 1 2 3 4 5 6; do echo $i; sleep 1; done"]);
        let output = crate::ffmpeg::bounded_command_output_progressing(
            slow,
            stall,
            ceiling,
            1024,
            "slow test read",
            None,
            crate::process_control::ChildWork::background(ACTIVITY),
        )
        .await
        .expect("a read that keeps delivering finishes");
        assert_eq!(output.stdout, b"1\n2\n3\n4\n5\n6\n");

        let mut silent = tokio::process::Command::new("sh");
        silent.args(["-c", "sleep 30"]);
        let started = std::time::Instant::now();
        let stopped = crate::ffmpeg::bounded_command_output_progressing(
            silent,
            stall,
            ceiling,
            1024,
            "silent test read",
            None,
            crate::process_control::ChildWork::background(ACTIVITY),
        )
        .await;
        assert!(matches!(
            stopped,
            Err(crate::ffmpeg::CaptureStop::Starved(_))
        ));
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn the_video_stream_is_found_by_its_type() {
        let probe =
            r#"{"streams":[{"index":0,"codec_type":"audio"},{"index":1,"codec_type":"video"}]}"#;
        assert_eq!(video_stream_index(probe), Some(1));
        // Cover art is a video stream too, and never the title's picture.
        let cover = r#"{"streams":[{"index":0,"codec_type":"video","disposition":{"attached_pic":1}},{"index":1,"codec_type":"video","disposition":{"attached_pic":0}}]}"#;
        assert_eq!(video_stream_index(cover), Some(1));
        assert_eq!(video_stream_index(r#"{"streams":[]}"#), None);
        assert_eq!(video_stream_index("not json"), None);
    }
}
