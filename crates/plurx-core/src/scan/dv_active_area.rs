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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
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
}
