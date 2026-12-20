//! A Dolby Vision title's Level 5 active-area timeline, the caption placement
//! hint of `docs/clients/DV-LEVEL5-CAPTION-HINT.md` (§3.2–§3.4).
//!
//! Pure: the levels pass hands in each picture's RPU result with its source
//! PTS, and this module turns them into runs. Level 5 here is only a hint, so
//! anything doubtful reads as *unknown*, and the client then keeps its own
//! luma detector:
//!
//! - DM metadata absent in an RPU → unknown. `use_prev_vdr_rpu_flag` is
//!   irrelevant: it reuses mapping (composer) data, not DM data.
//! - DM present without a Level 5 block → unknown (not "full raster", which
//!   is the M7 scorer's answer and wrong for a hint).
//! - An all-zero Level 5 block → zero ("no bar"). A client uses a zero area
//!   only to withdraw captions, because zero cannot be told apart from
//!   metadata left unset.
//! - A malformed, oversized or duplicate block, or offsets that leave no
//!   picture → unknown, and counted.
//!
//! Offsets are fractions of the *displayed* raster the caller passes in (the
//! probed width and height, after any conformance-window crop), in units of
//! 1/10000.

use dolby_vision::rpu::{
    dovi_rpu::DoviRpu, extension_metadata::blocks::ExtMetadataBlock, vdr_dm_data::VdrDmData,
};
use serde::{Deserialize, Serialize, Serializer};

pub const FORMAT: &str = "dv-active-area-v1";
/// The largest RPU NAL read; the processing contract bounds an RPU to the
/// same size (see `dv_levels`).
const MAX_RPU_NAL: usize = 4098;
const SCALE: u32 = 10_000;

/// More than one Level 5 block, or a level-5 block of another shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MalformedLevel5;

/// The Level 5 offsets `[left, top, right, bottom]` in one RPU's DM data, in
/// pixels; `Ok(None)` when it carries no Level 5 block. Shared with the M7
/// scorer, which keeps its own stricter reading around it.
pub fn level5_offsets(dm: &VdrDmData) -> Result<Option<[u16; 4]>, MalformedLevel5> {
    let mut blocks = dm.level_blocks_iter(5);
    let area = match blocks.next() {
        None => return Ok(None),
        Some(ExtMetadataBlock::Level5(area)) => [
            area.active_area_left_offset,
            area.active_area_top_offset,
            area.active_area_right_offset,
            area.active_area_bottom_offset,
        ],
        Some(_) => return Err(MalformedLevel5),
    };
    if blocks.next().is_some() {
        return Err(MalformedLevel5);
    }
    Ok(Some(area))
}

/// What one picture's RPU says about its active area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level5 {
    /// Offsets `[left, top, right, bottom]` in pixels, not all zero.
    Area([u16; 4]),
    /// An all-zero block.
    Zero,
    /// No DM metadata, or no Level 5 block.
    Unknown,
    /// Unparsable, oversized, duplicate or misshapen. Unknown, and counted.
    Malformed,
}

/// Reads one RPU NAL unit (HEVC UNSPEC62, header included).
pub fn read_level5(nal: &[u8]) -> Level5 {
    if nal.len() < 3 || (nal[0] >> 1) & 0x3f != 62 || nal.len() > MAX_RPU_NAL {
        return Level5::Malformed;
    }
    let Ok(Ok(rpu)) = std::panic::catch_unwind(|| DoviRpu::parse_unspec62_nalu(nal)) else {
        return Level5::Malformed;
    };
    if !rpu.header.vdr_dm_metadata_present_flag {
        return Level5::Unknown;
    }
    let Some(dm) = rpu.vdr_dm_data.as_ref() else {
        return Level5::Unknown;
    };
    match level5_offsets(dm) {
        Err(MalformedLevel5) => Level5::Malformed,
        Ok(None) => Level5::Unknown,
        Ok(Some([0, 0, 0, 0])) => Level5::Zero,
        Ok(Some(area)) => Level5::Area(area),
    }
}

/// One source picture as the levels pass lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picture {
    /// Presentation timestamp in the stream time base.
    pub pts: i64,
    /// Duration in the stream time base; used only for the last picture.
    pub duration: i64,
    pub level5: Level5,
}

/// An active area as fractions of the displayed raster, in 1/10000.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub top: u16,
    pub bottom: u16,
    pub left: u16,
    pub right: u16,
}

impl Area {
    pub fn is_zero(&self) -> bool {
        *self == Self::ZERO
    }

    const ZERO: Self = Self {
        top: 0,
        bottom: 0,
        left: 0,
        right: 0,
    };
}

impl Serialize for Area {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let fraction = |value: u16| f64::from(value) / f64::from(SCALE);
        let mut area = serializer.serialize_struct("Area", 4)?;
        area.serialize_field("top", &fraction(self.top))?;
        area.serialize_field("bottom", &fraction(self.bottom))?;
        area.serialize_field("left", &fraction(self.left))?;
        area.serialize_field("right", &fraction(self.right))?;
        area.end()
    }
}

/// Consecutive pictures with the same area: `[start, end)` in raw source
/// PTS, in the stream time base. `step` is the shortest picture span in the run, the frame
/// duration a client leads an expansion by. `area` is `None` when unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Run {
    pub start: i64,
    pub end: i64,
    pub step: i64,
    pub area: Option<Area>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeBase {
    pub num: u32,
    pub den: u32,
}

/// The served timeline, without its generation (the transport adds that).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Timeline {
    pub format: &'static str,
    pub frame: Frame,
    pub time_base: TimeBase,
    /// The container's format start time in microseconds, the origin of the
    /// source timeline that subtitle cues and `media_origin_ms` are on: a
    /// run's film time is `start * num / den` seconds minus this.
    pub origin_us: i64,
    pub runs: Vec<Run>,
    /// Pictures whose Level 5 was malformed (read as unknown); diagnostics.
    pub malformed: u64,
}

/// What the levels pass records for a title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Timeline(Timeline),
    /// No picture carries a usable, non-zero Level 5 area.
    NoActiveArea {
        malformed: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineError {
    /// A zero frame dimension or time base.
    Geometry,
    /// No pictures.
    Empty,
    /// Two pictures share a PTS, or a duration is not positive.
    Timing,
}

/// Builds the outcome from every picture of a title, in decode order. Each
/// picture keeps its own RPU's result; only then are they ordered by PTS.
pub fn build(
    frame: Frame,
    time_base: TimeBase,
    origin_us: i64,
    pictures: &[Picture],
) -> Result<Outcome, TimelineError> {
    if frame.width == 0 || frame.height == 0 || time_base.num == 0 || time_base.den == 0 {
        return Err(TimelineError::Geometry);
    }
    if pictures.is_empty() {
        return Err(TimelineError::Empty);
    }
    let mut ordered: Vec<(i64, i64, Option<Area>)> = Vec::with_capacity(pictures.len());
    let mut malformed = 0u64;
    for picture in pictures {
        let area = match picture.level5 {
            Level5::Malformed => {
                malformed += 1;
                None
            }
            Level5::Unknown => None,
            Level5::Zero => Some(Area::ZERO),
            Level5::Area(offsets) => {
                let area = fractions(offsets, frame);
                if area.is_none() {
                    malformed += 1;
                }
                area
            }
        };
        ordered.push((picture.pts, picture.duration, area));
    }
    ordered.sort_by_key(|(pts, _, _)| *pts);
    if ordered.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(TimelineError::Timing);
    }
    let mut runs: Vec<Run> = Vec::new();
    for (index, &(pts, duration, area)) in ordered.iter().enumerate() {
        let end = match ordered.get(index + 1) {
            Some(next) => next.0,
            None if duration > 0 => pts + duration,
            None => return Err(TimelineError::Timing),
        };
        let span = end - pts;
        match runs.last_mut() {
            Some(run) if run.area == area => {
                run.end = end;
                run.step = run.step.min(span);
            }
            _ => runs.push(Run {
                start: pts,
                end,
                step: span,
                area,
            }),
        }
    }
    if !runs
        .iter()
        .any(|run| run.area.is_some_and(|area| !area.is_zero()))
    {
        return Ok(Outcome::NoActiveArea { malformed });
    }
    Ok(Outcome::Timeline(Timeline {
        format: FORMAT,
        frame,
        time_base,
        origin_us,
        runs,
        malformed,
    }))
}

/// One packet of the levels pass's `framecrc` listing, in decode order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet {
    pub pts: i64,
    pub duration: i64,
    /// Bytes of the packet as the Annex B output carries it.
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub time_base: TimeBase,
    pub packets: Vec<Packet>,
}

/// Parses a one-stream `framecrc` listing (`#tb 0: num/den`, then
/// `stream, dts, pts, duration, size, crc` per packet).
pub fn parse_listing(framecrc: &str) -> Result<Listing, String> {
    let mut time_base = None;
    let mut packets = Vec::new();
    for line in framecrc.lines() {
        if let Some(rest) = line.strip_prefix("#tb ") {
            let (stream, base) = rest
                .split_once(':')
                .ok_or_else(|| format!("unreadable time base {line:?}"))?;
            let (num, den) = base
                .trim()
                .split_once('/')
                .ok_or_else(|| format!("unreadable time base {line:?}"))?;
            let parsed = (num.trim().parse::<u32>(), den.trim().parse::<u32>());
            match (stream.trim(), parsed) {
                ("0", (Ok(num), Ok(den))) if num > 0 && den > 0 && time_base.is_none() => {
                    time_base = Some(TimeBase { num, den });
                }
                _ => return Err(format!("unexpected time base {line:?}")),
            }
            continue;
        }
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        let number = |at: usize| -> Result<i64, String> {
            fields
                .get(at)
                .and_then(|field| field.parse::<i64>().ok())
                .ok_or_else(|| format!("unreadable packet line {line:?}"))
        };
        if number(0)? != 0 {
            return Err(format!("unexpected stream in {line:?}"));
        }
        let pts = number(2)?;
        if pts == i64::MIN {
            return Err(format!("a packet has no presentation time: {line:?}"));
        }
        let size =
            u64::try_from(number(4)?).map_err(|_| format!("unreadable packet size {line:?}"))?;
        packets.push(Packet {
            pts,
            duration: number(3)?,
            size,
        });
    }
    let time_base = time_base.ok_or("the listing has no time base")?;
    Ok(Listing { time_base, packets })
}

/// Gives each listed packet the Level 5 of the RPU that lies in it. `rpus`
/// are `(stream offset, reading)` in stream order; `total` is the byte count
/// of the Annex B output, which must equal the listed sizes or the read is
/// refused. A packet without an RPU is unknown; one with two is malformed.
pub fn assign(
    listing: &Listing,
    rpus: &[(u64, Level5)],
    total: u64,
) -> Result<Vec<Picture>, String> {
    let mut ends = Vec::with_capacity(listing.packets.len());
    let mut end = 0u64;
    for packet in &listing.packets {
        end = end
            .checked_add(packet.size)
            .ok_or("the listed sizes overflow")?;
        ends.push(end);
    }
    if end != total {
        return Err(format!(
            "the listing covers {end} bytes but the stream carried {total}"
        ));
    }
    let mut pictures: Vec<Picture> = listing
        .packets
        .iter()
        .map(|packet| Picture {
            pts: packet.pts,
            duration: packet.duration,
            level5: Level5::Unknown,
        })
        .collect();
    let mut filled = vec![false; pictures.len()];
    for &(offset, level5) in rpus {
        let index = ends.partition_point(|&end| end <= offset);
        let picture = pictures
            .get_mut(index)
            .ok_or_else(|| format!("an RPU at byte {offset} lies past the listing"))?;
        picture.level5 = if filled[index] {
            Level5::Malformed
        } else {
            level5
        };
        filled[index] = true;
    }
    Ok(pictures)
}

/// The largest stored timeline body. A title over it changes aspect so often
/// that it is recorded as [`StoredKind::TooVariable`] instead (a few thousand
/// runs are about 100 KB).
pub const MAX_STORED_BODY: usize = 256 * 1024;

/// The kind of a title's durable outcome (design §3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoredKind {
    /// A timeline, in the body.
    Timeline,
    /// No picture carries a usable, non-zero Level 5 area.
    NoActiveArea,
    /// The levels record is unreadable: no RPU, nothing parsable, or the
    /// read degraded after its attempt limit.
    Unreadable,
    /// The timeline's JSON is over [`MAX_STORED_BODY`].
    TooVariable,
    /// The levels were read, but the packet listing, the timing, the frame
    /// size or the source origin could not yield a trustworthy timeline.
    /// It holds for this source, probe document and FFmpeg build.
    Refused,
}

impl StoredKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timeline => "timeline",
            Self::NoActiveArea => "no_active_area",
            Self::Unreadable => "unreadable",
            Self::TooVariable => "too_variable",
            Self::Refused => "refused",
        }
    }

    /// The outcome a refusal code names: the `404` codes of the endpoint
    /// (design §4.1) are the negative kinds' own names. `None` for anything
    /// else, `timeline` included.
    pub fn refusal(code: &str) -> Option<Self> {
        [
            Self::NoActiveArea,
            Self::Unreadable,
            Self::TooVariable,
            Self::Refused,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == code)
    }
}

/// What the levels job stores for a title beside its levels record: the
/// outcome and, for a timeline, the timeline's JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredOutcome {
    pub outcome: StoredKind,
    /// The [`Timeline`] JSON; present exactly when `outcome` is `timeline`.
    pub body: Option<String>,
}

impl StoredOutcome {
    pub fn of(outcome: &Outcome) -> Self {
        let Outcome::Timeline(timeline) = outcome else {
            return Self::kind(StoredKind::NoActiveArea);
        };
        match serde_json::to_string(timeline) {
            Ok(body) if body.len() <= MAX_STORED_BODY => Self {
                outcome: StoredKind::Timeline,
                body: Some(body),
            },
            _ => Self::kind(StoredKind::TooVariable),
        }
    }

    pub fn unreadable() -> Self {
        Self::kind(StoredKind::Unreadable)
    }

    pub fn refused() -> Self {
        Self::kind(StoredKind::Refused)
    }

    fn kind(outcome: StoredKind) -> Self {
        Self {
            outcome,
            body: None,
        }
    }

    /// Whether this is an outcome [`Self::of`], [`Self::unreadable`] or
    /// [`Self::refused`] could have produced.
    pub fn well_formed(&self) -> bool {
        match (&self.outcome, &self.body) {
            (StoredKind::Timeline, Some(body)) => body.len() <= MAX_STORED_BODY,
            (StoredKind::Timeline, None) => false,
            (_, body) => body.is_none(),
        }
    }
}

/// The revision of the transport conversion below. It is part of every
/// served generation, so a corrected conversion changes the `ETag` of every
/// timeline without a library re-read (design §4.3).
pub const SERVED_REVISION: &str = "dv-active-area-served-1";

/// The served `dv-active-area-v1` document (design §4.1).
///
/// Runs are on the source timeline of `pgs-v1` cue times: stored raw PTS
/// minus the container's format start, in the stream time base. The value
/// of that timeline at a session's player-local zero is its
/// `media_origin_ms`, so a client maps a boundary to item time as
/// `start · num / den − base`. `origin_us` is not served: the subtraction
/// is already done, and a second offset convention is what §4.3 forbids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Served {
    pub format: &'static str,
    /// Content hash of the stored body and [`SERVED_REVISION`]; the `ETag`.
    pub generation: String,
    pub frame: Frame,
    pub time_base: TimeBase,
    pub runs: Vec<Run>,
    /// Pictures whose Level 5 was malformed; diagnostics (§6.5).
    pub malformed: u64,
}

/// A stored body that does not read as a timeline [`build`] could have made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeError(pub String);

impl std::fmt::Display for ServeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "stored DV active-area timeline: {}", self.0)
    }
}

/// The stored body as written by [`StoredOutcome::of`].
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredTimeline {
    format: String,
    frame: Frame,
    time_base: TimeBase,
    origin_us: i64,
    runs: Vec<StoredRun>,
    malformed: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredRun {
    start: i64,
    end: i64,
    step: i64,
    area: Option<StoredArea>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredArea {
    top: f64,
    bottom: f64,
    left: f64,
    right: f64,
}

/// The format start in stream ticks, rounded to the nearest tick.
///
/// FFprobe prints the start to the microsecond, so the stored origin is
/// itself rounded; the nearest tick is the best the record allows. For a
/// 90 kHz MPEG-TS stream that is within 0.6 of the tick the container
/// started on (§4.3).
pub fn origin_ticks(origin_us: i64, time_base: TimeBase) -> Option<i64> {
    if time_base.num == 0 || time_base.den == 0 {
        return None;
    }
    let numerator = i128::from(origin_us).checked_mul(i128::from(time_base.den))?;
    let denominator = i128::from(time_base.num) * 1_000_000;
    let rounded = (numerator.abs() * 2 + denominator) / (denominator * 2);
    i64::try_from(if numerator < 0 { -rounded } else { rounded }).ok()
}

/// Converts a stored timeline body into what the endpoint serves: run times
/// moved from raw source PTS onto the source timeline (`raw − origin`).
pub fn serve(body: &str) -> Result<Served, ServeError> {
    let refuse = |why: &str| ServeError(why.to_owned());
    let stored: StoredTimeline =
        serde_json::from_str(body).map_err(|error| ServeError(error.to_string()))?;
    if stored.format != FORMAT {
        return Err(refuse("unknown format"));
    }
    if stored.frame.width == 0 || stored.frame.height == 0 {
        return Err(refuse("no frame size"));
    }
    let origin =
        origin_ticks(stored.origin_us, stored.time_base).ok_or_else(|| refuse("no time base"))?;
    let runs = shifted_runs(&stored.runs, origin)?;
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(SERVED_REVISION.as_bytes());
    hash.update(b"\n");
    hash.update(body.as_bytes());
    Ok(Served {
        format: FORMAT,
        generation: hex::encode(hash.finalize()),
        frame: stored.frame,
        time_base: stored.time_base,
        runs,
        malformed: stored.malformed,
    })
}

/// The runs of a body [`build`] could have made, moved by `-origin` ticks:
/// at least one, each with a span and a step within it, in order and not
/// overlapping, each area in exact 1/10000 of the frame.
fn shifted_runs(stored: &[StoredRun], origin: i64) -> Result<Vec<Run>, ServeError> {
    let refuse = |why: &str| ServeError(why.to_owned());
    if stored.is_empty() {
        return Err(refuse("no runs"));
    }
    let mut runs = Vec::with_capacity(stored.len());
    let mut previous_end = i64::MIN;
    for run in stored {
        if run.start >= run.end || run.step <= 0 || run.step > run.end - run.start {
            return Err(refuse("a run has no span"));
        }
        if run.start < previous_end {
            return Err(refuse("runs overlap"));
        }
        previous_end = run.end;
        let area = run.area.as_ref().map(stored_area).transpose()?;
        runs.push(Run {
            start: run
                .start
                .checked_sub(origin)
                .ok_or_else(|| refuse("start overflows"))?,
            end: run
                .end
                .checked_sub(origin)
                .ok_or_else(|| refuse("end overflows"))?,
            step: run.step,
            area,
        });
    }
    Ok(runs)
}

/// A served document as another node sent it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayedTimeline {
    format: String,
    generation: String,
    frame: Frame,
    time_base: TimeBase,
    runs: Vec<StoredRun>,
    malformed: u64,
}

/// Reads a served document another node sent (a Cinema Sharing Source) as
/// exactly what [`serve`] produces, for a receiver to re-serialize rather
/// than relay bytes it has not understood: the same fields and no others, a
/// 64-hex generation, a frame and time base, and runs [`serve`] could have
/// written. The runs are already on the source timeline and stay there.
pub fn relayed(bytes: &[u8]) -> Result<Served, ServeError> {
    let refuse = |why: &str| ServeError(why.to_owned());
    let relayed: RelayedTimeline =
        serde_json::from_slice(bytes).map_err(|error| ServeError(error.to_string()))?;
    if relayed.format != FORMAT {
        return Err(refuse("unknown format"));
    }
    if relayed.generation.len() != 64
        || !relayed
            .generation
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(refuse("the generation is not a content hash"));
    }
    if relayed.frame.width == 0 || relayed.frame.height == 0 {
        return Err(refuse("no frame size"));
    }
    if relayed.time_base.num == 0 || relayed.time_base.den == 0 {
        return Err(refuse("no time base"));
    }
    let runs = shifted_runs(&relayed.runs, 0)?;
    Ok(Served {
        format: FORMAT,
        generation: relayed.generation,
        frame: relayed.frame,
        time_base: relayed.time_base,
        runs,
        malformed: relayed.malformed,
    })
}

/// A stored fraction back in 1/10000 units; it was written from them, so it
/// must land on one exactly.
fn stored_area(area: &StoredArea) -> Result<Area, ServeError> {
    let units = |fraction: f64| -> Result<u16, ServeError> {
        let scaled = fraction * f64::from(SCALE);
        let rounded = scaled.round();
        if !(0.0..f64::from(SCALE)).contains(&rounded) || (scaled - rounded).abs() > 1e-6 {
            return Err(ServeError("an area is not in 1/10000 of the frame".into()));
        }
        Ok(rounded as u16)
    };
    Ok(Area {
        top: units(area.top)?,
        bottom: units(area.bottom)?,
        left: units(area.left)?,
        right: units(area.right)?,
    })
}

/// Pixel offsets as fractions of the displayed raster; `None` when they leave
/// no picture.
fn fractions([left, top, right, bottom]: [u16; 4], frame: Frame) -> Option<Area> {
    let (width, height) = (frame.width, frame.height);
    if u32::from(left) + u32::from(right) >= width || u32::from(top) + u32::from(bottom) >= height {
        return None;
    }
    let scale = |offset: u16, dimension: u32| -> u16 {
        // Rounded to nearest; the bound above keeps it below SCALE.
        ((u64::from(offset) * u64::from(SCALE) + u64::from(dimension) / 2) / u64::from(dimension))
            as u16
    };
    Some(Area {
        top: scale(top, height),
        bottom: scale(bottom, height),
        left: scale(left, width),
        right: scale(right, width),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dolby_vision::rpu::extension_metadata::blocks::ExtMetadataBlockLevel5;

    const FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/dv-runtime/p8-piecewise.nal");
    const UHD: Frame = Frame {
        width: 3840,
        height: 2160,
    };
    const TB: TimeBase = TimeBase { num: 1, den: 24000 };

    fn rpu_with(edit: impl FnOnce(&mut DoviRpu)) -> Vec<u8> {
        let mut rpu = DoviRpu::parse_unspec62_nalu(FIXTURE).expect("fixture");
        rpu.vdr_dm_data
            .as_mut()
            .expect("display metadata")
            .remove_metadata_level(5);
        edit(&mut rpu);
        rpu.modified = true;
        rpu.write_hevc_unspec62_nalu().expect("RPU")
    }

    fn with_l5(left: u16, right: u16, top: u16, bottom: u16) -> Vec<u8> {
        rpu_with(|rpu| {
            rpu.vdr_dm_data
                .as_mut()
                .expect("built")
                .add_metadata_block(ExtMetadataBlock::Level5(
                    ExtMetadataBlockLevel5::from_offsets(left, right, top, bottom),
                ))
                .expect("level 5");
        })
    }

    fn picture(pts: i64, level5: Level5) -> Picture {
        Picture {
            pts,
            duration: 1001,
            level5,
        }
    }

    fn area(top: u16, bottom: u16) -> Option<Area> {
        Some(Area {
            top,
            bottom,
            left: 0,
            right: 0,
        })
    }

    #[test]
    fn level5_reads_offsets_zero_and_absence() {
        assert_eq!(
            read_level5(&with_l5(0, 0, 260, 260)),
            Level5::Area([0, 260, 0, 260])
        );
        assert_eq!(read_level5(&with_l5(0, 0, 0, 0)), Level5::Zero);
        assert_eq!(read_level5(&rpu_with(|_| {})), Level5::Unknown);
    }

    #[test]
    fn missing_display_metadata_is_unknown() {
        let nal = rpu_with(|rpu| {
            rpu.header.vdr_dm_metadata_present_flag = false;
            rpu.vdr_dm_data = None;
        });
        assert_eq!(read_level5(&nal), Level5::Unknown);
    }

    #[test]
    fn malformed_and_oversized_rpus_are_counted_not_trusted() {
        assert_eq!(
            read_level5(&[0x7c, 0x01, 0x19, 0xff, 0x00]),
            Level5::Malformed
        );
        assert_eq!(read_level5(&[0x40, 0x01, 0x00]), Level5::Malformed);
        let mut oversized = vec![0x7c, 0x01];
        oversized.resize(MAX_RPU_NAL + 1, 0x55);
        assert_eq!(read_level5(&oversized), Level5::Malformed);
    }

    #[test]
    fn runs_follow_presentation_order_not_decode_order() {
        // Decode order I P B B: PTS 0, 3, 1, 2 (in units of 1001).
        let letterbox = Level5::Area([0, 260, 0, 260]);
        let pictures = [
            picture(0, letterbox),
            picture(3003, Level5::Zero),
            picture(1001, letterbox),
            picture(2002, Level5::Zero),
        ];
        let Outcome::Timeline(timeline) = build(UHD, TB, 0, &pictures).expect("timeline") else {
            panic!("timeline");
        };
        assert_eq!(
            timeline.runs,
            vec![
                Run {
                    start: 0,
                    end: 2002,
                    step: 1001,
                    area: area(1204, 1204)
                },
                Run {
                    start: 2002,
                    end: 4004,
                    step: 1001,
                    area: area(0, 0)
                },
            ]
        );
        assert_eq!(timeline.malformed, 0);
    }

    #[test]
    fn unknown_splits_runs_and_step_is_the_shortest_span() {
        let letterbox = Level5::Area([0, 276, 0, 276]);
        let pictures = [
            picture(0, letterbox),
            picture(1001, letterbox),
            picture(1501, letterbox),
            picture(2502, Level5::Unknown),
            picture(3503, Level5::Malformed),
            picture(4504, letterbox),
        ];
        let Outcome::Timeline(timeline) = build(UHD, TB, 0, &pictures).expect("timeline") else {
            panic!("timeline");
        };
        assert_eq!(
            timeline.runs,
            vec![
                Run {
                    start: 0,
                    end: 2502,
                    step: 500,
                    area: area(1278, 1278)
                },
                Run {
                    start: 2502,
                    end: 4504,
                    step: 1001,
                    area: None
                },
                Run {
                    start: 4504,
                    end: 5505,
                    step: 1001,
                    area: area(1278, 1278)
                },
            ]
        );
        assert_eq!(timeline.malformed, 1);
    }

    #[test]
    fn fractions_use_the_displayed_raster() {
        // A 1080-line picture coded at 1088 with a conformance window: the
        // caller passes the displayed 1920x1080.
        let hd = Frame {
            width: 1920,
            height: 1080,
        };
        let Outcome::Timeline(timeline) =
            build(hd, TB, 0, &[picture(0, Level5::Area([0, 140, 0, 140]))]).expect("built")
        else {
            panic!("timeline");
        };
        assert_eq!(timeline.runs[0].area, area(1296, 1296));
    }

    #[test]
    fn offsets_that_leave_no_picture_are_unknown() {
        let pictures = [
            picture(0, Level5::Area([0, 1080, 0, 1080])),
            picture(1001, Level5::Area([0, 200, 0, 200])),
        ];
        let Outcome::Timeline(timeline) = build(UHD, TB, 0, &pictures).expect("timeline") else {
            panic!("timeline");
        };
        assert_eq!(timeline.runs[0].area, None);
        assert_eq!(timeline.malformed, 1);
    }

    #[test]
    fn a_title_without_a_usable_area_has_no_timeline() {
        let pictures = [
            picture(0, Level5::Zero),
            picture(1001, Level5::Unknown),
            picture(2002, Level5::Malformed),
        ];
        assert_eq!(
            build(UHD, TB, 0, &pictures),
            Ok(Outcome::NoActiveArea { malformed: 1 })
        );
    }

    #[test]
    fn corrupt_timing_and_geometry_are_refused() {
        let twice = [picture(0, Level5::Zero), picture(0, Level5::Zero)];
        assert_eq!(build(UHD, TB, 0, &twice), Err(TimelineError::Timing));
        assert_eq!(build(UHD, TB, 0, &[]), Err(TimelineError::Empty));
        let flat = Frame {
            width: 3840,
            height: 0,
        };
        assert_eq!(build(flat, TB, 0, &twice), Err(TimelineError::Geometry));
        let last = [Picture {
            pts: 0,
            duration: 0,
            level5: Level5::Zero,
        }];
        assert_eq!(build(UHD, TB, 0, &last), Err(TimelineError::Timing));
    }

    #[test]
    fn the_listing_parses_one_stream_in_decode_order() {
        let framecrc = "#format: frame checksums\n#tb 0: 1/24000\n#media_type 0: video\n\
            0,          0,          0,     1001,     4096, 0x1\n\
            0,       1001,       3003,     1001,      300, 0x2\n\
            0,       2002,       1001,     1001,      280, 0x3\n";
        let listing = parse_listing(framecrc).expect("listing");
        assert_eq!(listing.time_base, TB);
        assert_eq!(
            listing
                .packets
                .iter()
                .map(|p| (p.pts, p.size))
                .collect::<Vec<_>>(),
            vec![(0, 4096), (3003, 300), (1001, 280)]
        );
        assert!(parse_listing("0, 0, 0, 1001, 10, 0x1\n").is_err());
        assert!(parse_listing("#tb 0: 1/24000\n1, 0, 0, 1001, 10, 0x1\n").is_err());
        assert!(parse_listing("#tb 0: 1/24000\n0, 0, -9223372036854775808, 1, 10, 0x1\n").is_err());
    }

    #[test]
    fn rpus_are_assigned_to_the_packet_that_holds_them() {
        let listing = Listing {
            time_base: TB,
            packets: vec![
                Packet {
                    pts: 0,
                    duration: 1001,
                    size: 100,
                },
                Packet {
                    pts: 2002,
                    duration: 1001,
                    size: 50,
                },
                Packet {
                    pts: 1001,
                    duration: 1001,
                    size: 50,
                },
            ],
        };
        let letterbox = Level5::Area([0, 260, 0, 260]);
        let pictures =
            assign(&listing, &[(90, letterbox), (104, Level5::Zero)], 200).expect("assigned");
        assert_eq!(
            pictures
                .iter()
                .map(|p| (p.pts, p.level5))
                .collect::<Vec<_>>(),
            vec![
                (0, letterbox),
                (2002, Level5::Zero),
                (1001, Level5::Unknown)
            ]
        );
        let twice = assign(&listing, &[(10, letterbox), (90, letterbox)], 200).expect("assigned");
        assert_eq!(twice[0].level5, Level5::Malformed);
        assert!(assign(&listing, &[], 199).is_err());
        assert!(assign(&listing, &[(200, letterbox)], 200).is_err());
    }

    #[test]
    fn the_served_shape_matches_the_design() {
        let Outcome::Timeline(timeline) =
            build(UHD, TB, 0, &[picture(0, Level5::Area([0, 260, 0, 260]))]).expect("built")
        else {
            panic!("timeline");
        };
        assert_eq!(
            serde_json::to_value(&timeline).expect("serializes"),
            serde_json::json!({
                "format": "dv-active-area-v1",
                "frame": {"width": 3840, "height": 2160},
                "time_base": {"num": 1, "den": 24000},
                "origin_us": 0,
                "runs": [{"start": 0, "end": 1001, "step": 1001,
                          "area": {"top": 0.1204, "bottom": 0.1204, "left": 0.0, "right": 0.0}}],
                "malformed": 0
            })
        );
    }

    /// A timeline is stored as its served JSON; no usable area, an unreadable
    /// record and an oversized timeline are stored without a body.
    #[test]
    fn the_stored_outcome_carries_a_body_only_for_a_timeline() {
        let built =
            build(UHD, TB, 0, &[picture(0, Level5::Area([0, 260, 0, 260]))]).expect("built");
        let stored = StoredOutcome::of(&built);
        assert_eq!(stored.outcome, StoredKind::Timeline);
        let Outcome::Timeline(timeline) = &built else {
            panic!("timeline");
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(stored.body.as_deref().expect("body"))
                .expect("JSON"),
            serde_json::to_value(timeline).expect("timeline JSON")
        );
        assert!(stored.well_formed());
        let none = StoredOutcome::of(&Outcome::NoActiveArea { malformed: 2 });
        assert_eq!(
            (none.outcome, none.body.as_deref()),
            (StoredKind::NoActiveArea, None)
        );
        assert!(none.well_formed() && StoredOutcome::unreadable().well_formed());
        assert!(StoredOutcome::refused().well_formed());
        assert_eq!(
            serde_json::to_value(StoredOutcome::unreadable()).expect("JSON"),
            serde_json::json!({"outcome": "unreadable", "body": null})
        );

        // Alternating areas never merge, so each picture is its own run.
        let pictures: Vec<Picture> = (0..4000)
            .map(|index| {
                let rows = if index % 2 == 0 { 260 } else { 280 };
                picture(index * 1001, Level5::Area([0, rows, 0, rows]))
            })
            .collect();
        let variable = StoredOutcome::of(&build(UHD, TB, 0, &pictures).expect("built"));
        assert_eq!(
            (variable.outcome, variable.body),
            (StoredKind::TooVariable, None)
        );
        for kind in [
            StoredKind::Timeline,
            StoredKind::NoActiveArea,
            StoredKind::Unreadable,
            StoredKind::TooVariable,
            StoredKind::Refused,
        ] {
            assert_eq!(
                serde_json::to_value(kind).expect("JSON"),
                serde_json::json!(kind.as_str())
            );
        }
        let malformed = StoredOutcome {
            outcome: StoredKind::Unreadable,
            body: Some("{}".into()),
        };
        assert!(!malformed.well_formed());
    }

    /// The served runs are the stored raw PTS minus the container start, in
    /// the same ticks; frame, time base, `step`, areas and the malformed
    /// count pass through, and `origin_us` is not served.
    #[test]
    fn serving_moves_raw_pts_onto_the_source_timeline() {
        // An MPEG-TS clock: 90 kHz, the container starting at 10.0 s and the
        // video half a second later.
        let tb = TimeBase {
            num: 1,
            den: 90_000,
        };
        let origin_us = 10_000_000;
        let first = 945_000;
        let pictures: Vec<Picture> = (0..6)
            .map(|index| Picture {
                pts: first + index * 3754,
                duration: 3754,
                level5: if index < 3 {
                    Level5::Area([0, 260, 0, 260])
                } else {
                    Level5::Zero
                },
            })
            .collect();
        let built = build(UHD, tb, origin_us, &pictures).expect("built");
        let stored = StoredOutcome::of(&built);
        let body = stored.body.as_deref().expect("timeline body");
        let served = serve(body).expect("served");
        assert_eq!(served.format, FORMAT);
        assert_eq!((served.frame, served.time_base), (UHD, tb));
        assert_eq!(served.malformed, 0);
        let Outcome::Timeline(timeline) = &built else {
            panic!("timeline");
        };
        assert_eq!(served.runs.len(), timeline.runs.len());
        for (served, raw) in served.runs.iter().zip(&timeline.runs) {
            assert_eq!(served.start, raw.start - 900_000);
            assert_eq!(served.end, raw.end - 900_000);
            assert_eq!((served.step, served.area), (raw.step, raw.area));
        }
        // The first run starts where the video does on the container clock.
        assert_eq!(served.runs[0].start, 45_000, "0.5 s at 90 kHz");
        assert_eq!(served.runs.last().expect("runs").end, 45_000 + 6 * 3754);
        let json = serde_json::to_value(&served).expect("JSON");
        assert_eq!(
            json["runs"][0],
            serde_json::json!({"start": 45_000, "end": 45_000 + 3 * 3754, "step": 3754,
                "area": {"top": 0.1204, "bottom": 0.1204, "left": 0.0, "right": 0.0}})
        );
        assert!(json.get("origin_us").is_none());
        assert_eq!(json["generation"], served.generation);
        assert_eq!(served.generation.len(), 64);
    }

    /// The generation is the content hash: stable for one body, different
    /// for another, and different for another conversion revision.
    #[test]
    fn the_served_generation_names_the_body_and_the_conversion() {
        let body = |origin_us| {
            StoredOutcome::of(
                &build(
                    UHD,
                    TB,
                    origin_us,
                    &[picture(0, Level5::Area([0, 260, 0, 260]))],
                )
                .expect("built"),
            )
            .body
            .expect("body")
        };
        let a = serve(&body(0)).expect("served");
        assert_eq!(a.generation, serve(&body(0)).expect("again").generation);
        assert_ne!(a.generation, serve(&body(1_000)).expect("other").generation);
        use sha2::{Digest, Sha256};
        assert_eq!(
            a.generation,
            hex::encode(Sha256::digest(
                format!("{SERVED_REVISION}\n{}", body(0)).as_bytes()
            ))
        );
    }

    /// The served bytes and generation of one fixed stored body, pinned. A
    /// change to `serve` or to the served serialization fails here: bump
    /// [`SERVED_REVISION`] with it, so every client's cached `ETag` moves.
    #[test]
    fn the_served_bytes_are_pinned_to_the_served_revision() {
        const STORED: &str = r#"{"format":"dv-active-area-v1","frame":{"width":3840,"height":2160},"time_base":{"num":1,"den":90000},"origin_us":10000000,"runs":[{"start":945000,"end":956262,"step":3754,"area":{"top":0.1204,"bottom":0.1204,"left":0.0,"right":0.0}},{"start":956262,"end":967524,"step":3754,"area":null}],"malformed":0}"#;
        const SERVED: &str = r#"{"format":"dv-active-area-v1","generation":"deeccca50c8b891757b31656d2aaa5b8bc7bda9b2304b20db7a49408bbd18804","frame":{"width":3840,"height":2160},"time_base":{"num":1,"den":90000},"runs":[{"start":45000,"end":56262,"step":3754,"area":{"top":0.1204,"bottom":0.1204,"left":0.0,"right":0.0}},{"start":56262,"end":67524,"step":3754,"area":null}],"malformed":0}"#;
        assert_eq!(
            SERVED_REVISION, "dv-active-area-served-1",
            "a new revision re-pins the bytes below"
        );
        let served = serve(STORED).expect("served");
        assert_eq!(serde_json::to_string(&served).expect("JSON"), SERVED);
        // A receiver re-serializes exactly the bytes the Source sent.
        let relayed = relayed(SERVED.as_bytes()).expect("relayed");
        assert_eq!(relayed, served);
        assert_eq!(serde_json::to_string(&relayed).expect("JSON"), SERVED);
    }

    /// A relayed document is only one `serve` could have written.
    #[test]
    fn a_relayed_document_is_read_closed() {
        let good: serde_json::Value = serde_json::from_str(r#"{"format":"dv-active-area-v1","generation":"deeccca50c8b891757b31656d2aaa5b8bc7bda9b2304b20db7a49408bbd18804","frame":{"width":1920,"height":1080},"time_base":{"num":1,"den":1000},"runs":[{"start":-42,"end":0,"step":42,"area":null}],"malformed":0}"#).expect("JSON");
        assert!(relayed(good.to_string().as_bytes()).is_ok());
        let with = |path: &[&str], value: serde_json::Value| {
            let mut document = good.clone();
            let mut at = &mut document;
            for key in &path[..path.len() - 1] {
                at = match key.parse::<usize>() {
                    Ok(index) => &mut at[index],
                    Err(_) => &mut at[*key],
                };
            }
            at[path[path.len() - 1]] = value;
            document.to_string()
        };
        for bad in [
            with(&["format"], "pgs-v1".into()),
            with(&["generation"], "A".repeat(64).into()),
            with(&["generation"], "ab".into()),
            with(&["origin_us"], 0.into()),
            with(&["frame", "width"], 0.into()),
            with(&["time_base", "den"], 0.into()),
            with(&["runs"], serde_json::json!([])),
            with(&["runs", "0", "step"], 0.into()),
            with(&["runs", "0", "end"], (-42).into()),
            with(
                &["runs", "0", "area"],
                serde_json::json!({"top":0.33333,"bottom":0.0,"left":0.0,"right":0.0}),
            ),
            with(&["runs", "0", "extra"], true.into()),
        ] {
            assert!(relayed(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    /// Ticks round to the nearest; a negative start and a tick-exact one are
    /// exact.
    #[test]
    fn the_origin_converts_to_the_nearest_tick() {
        let ts = TimeBase {
            num: 1,
            den: 90_000,
        };
        assert_eq!(origin_ticks(1_400_000, ts), Some(126_000));
        // 126001 ticks print as 1.400011 s: 126000.99 ticks back.
        assert_eq!(origin_ticks(1_400_011, ts), Some(126_001));
        assert_eq!(origin_ticks(-1_500_000, ts), Some(-135_000));
        assert_eq!(origin_ticks(0, TB), Some(0));
        let mkv = TimeBase { num: 1, den: 1000 };
        assert_eq!(origin_ticks(41_708, mkv), Some(42));
        assert_eq!(origin_ticks(1, TimeBase { num: 0, den: 1 }), None);
    }

    /// A body this module could not have written is an error, never served.
    #[test]
    fn serving_refuses_a_body_build_could_not_have_written() {
        let good = serde_json::json!({
            "format": FORMAT, "frame": {"width": 3840, "height": 2160},
            "time_base": {"num": 1, "den": 24000}, "origin_us": 0,
            "runs": [{"start": 0, "end": 1001, "step": 1001, "area": null}],
            "malformed": 0
        });
        assert!(serve(&good.to_string()).is_ok());
        let mutated = |path: &[&str], value: serde_json::Value| {
            let mut body = good.clone();
            let mut target = &mut body;
            for key in &path[..path.len() - 1] {
                target = if let Ok(index) = key.parse::<usize>() {
                    &mut target[index]
                } else {
                    &mut target[*key]
                };
            }
            target[path[path.len() - 1]] = value;
            body.to_string()
        };
        for bad in [
            mutated(&["format"], "pgs-v1".into()),
            mutated(&["frame", "width"], 0.into()),
            mutated(&["time_base", "den"], 0.into()),
            mutated(&["runs"], serde_json::json!([])),
            mutated(&["runs", "0", "end"], 0.into()),
            mutated(&["runs", "0", "step"], 0.into()),
            mutated(&["runs", "0", "step"], 2000.into()),
            mutated(
                &["runs", "0", "area"],
                serde_json::json!({"top": 0.12345, "bottom": 0.0, "left": 0.0, "right": 0.0}),
            ),
            mutated(
                &["runs", "0", "area"],
                serde_json::json!({"top": 1.0, "bottom": 0.0, "left": 0.0, "right": 0.0}),
            ),
            mutated(&["extra"], 1.into()),
            "not json".to_owned(),
        ] {
            assert!(serve(&bad).is_err(), "{bad}");
        }
        let overlapping = serde_json::json!({
            "format": FORMAT, "frame": {"width": 3840, "height": 2160},
            "time_base": {"num": 1, "den": 24000}, "origin_us": 0,
            "runs": [{"start": 0, "end": 1001, "step": 1001, "area": null},
                     {"start": 1000, "end": 2002, "step": 1001, "area": null}],
            "malformed": 0
        });
        assert!(serve(&overlapping.to_string()).is_err());
    }

    #[test]
    fn refusal_codes_are_the_negative_kinds() {
        for kind in [
            StoredKind::NoActiveArea,
            StoredKind::Unreadable,
            StoredKind::TooVariable,
            StoredKind::Refused,
        ] {
            assert_eq!(StoredKind::refusal(kind.as_str()), Some(kind));
        }
        assert_eq!(StoredKind::refusal("timeline"), None);
        assert_eq!(StoredKind::refusal("sharing_asset_not_found"), None);
    }
}
