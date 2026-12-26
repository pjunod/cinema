//! The title scan that generates HDR10+ for a Dolby Vision title.
//!
//! Two reads of the whole title, then one ST 2094-40 message per shot
//! ([`crate::hdr10plus_gen`]):
//!
//! 1. **RPUs.** A stream copy keeping only the RPU NAL units (type 62), with
//!    a `framecrc` listing of every picture
//!    ([`super::vod_hdr10plus::metadata_span_reads`]). Each picture's RPU
//!    gives its shot facts; [`crate::hdr10plus_gen::shot_starts`] cuts and
//!    pools the shots. Nothing is decoded.
//! 2. **Pixels.** A decode of the HDR10 picture the display receives (the
//!    base layer; RPUs and any enhancement layer are not applied), converted
//!    to full-range 10-bit planar R'G'B' and subsampled by nearest neighbour
//!    to at least half the width, so each kept pixel is a real pixel: a
//!    filtered downscale averages small highlights away and would understate
//!    MaxSCL and the 99.98th percentile. Frames arrive in presentation order,
//!    one per listed picture, and are refused when the counts disagree.
//!
//! Times are the source stream's own presentation times (no film origin).
use super::vod_hdr10plus::{
    metadata_span_reads, parse_hdr10plus_listing, split_span_units, Hdr10PlusListing,
    Hdr10PlusSpanReads,
};
use super::VodSourceClock;
use crate::hdr10plus_gen::{rpu_shot_mark, shot_starts, PqTable, SceneStatistics, ShotMark};

/// Hashed into the identity of every delivery that carries generated
/// HDR10+, beside the scan's own digest.
pub const HDR10PLUS_GENERATION_VERSION: &str = "plurx-hdr10plus-gen-v1";

/// The narrowest proxy the pixel read uses.
pub const PROXY_MIN_WIDTH: u32 = 960;

/// The pixel read's frame size for a `width`×`height` picture: half the
/// width, at least [`PROXY_MIN_WIDTH`] and never wider than the picture,
/// even, with the height in proportion.
pub fn proxy_size(width: u32, height: u32) -> Option<(u32, u32)> {
    if width < 2 || height < 2 {
        return None;
    }
    let target = (width / 2).max(PROXY_MIN_WIDTH).min(width) & !1;
    let scaled = (u64::from(height) * u64::from(target) + u64::from(width) / 2) / u64::from(width);
    Some((target, (scaled as u32).max(2) & !1))
}

/// The RPU read of the whole title (`duration` seconds).
pub fn rpu_reads(input: &str, stream: usize, duration: f64) -> Hdr10PlusSpanReads {
    metadata_span_reads(
        input,
        "hevc_mp4toannexb,filter_units=pass_types=62",
        VodSourceClock::ReportedOrigin(0),
        stream,
        0.0,
        duration,
    )
}

/// Every picture in presentation order, each with its RPU's shot facts.
pub fn rpu_marks(
    listing: &Hdr10PlusListing,
    payloads: &[u8],
) -> Result<(Vec<i64>, Vec<Option<ShotMark>>), String> {
    let mut pictures = listing.pictures.clone();
    pictures.sort_unstable();
    pictures.dedup();
    if pictures.len() != listing.pictures.len() {
        return Err("two pictures share a presentation time".into());
    }
    let mut marks = vec![None; pictures.len()];
    for (pts, unit) in split_span_units(listing, payloads)? {
        let Ok(index) = pictures.binary_search(&pts) else {
            return Err(format!("an RPU at {pts} has no picture"));
        };
        marks[index] = crate::fmp4::annexb_nals(unit)
            .into_iter()
            .filter(|nal| nal.len() > 2 && (nal[0] >> 1) & 0x3F == 62)
            .find_map(rpu_shot_mark);
    }
    Ok((pictures, marks))
}

/// Parse the RPU read's listing.
pub fn parse_rpu_listing(framecrc: &str) -> Result<Hdr10PlusListing, String> {
    parse_hdr10plus_listing(framecrc)
}

/// Where a resumed pixel read starts: the input is sought to `seek`
/// (seconds after the file's start, at or before the first wanted picture,
/// landing on the keyframe before it), and only pictures presenting at or
/// after `from` (the source's own time, in seconds) are kept.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelStart {
    pub seek: f64,
    pub from: f64,
}

/// The pixel read: full-range 10-bit planar R'G'B' (FFmpeg `gbrp10le`, so
/// the planes are G, B, R), `size` per frame, on stdout. With `start`, it
/// begins at that picture instead of the title's first. It decodes on
/// `threads`, which its job must have claimed.
pub fn proxy_decode_args(
    input: &str,
    stream: usize,
    size: (u32, u32),
    start: Option<PixelStart>,
    threads: usize,
) -> Vec<String> {
    let (width, height) = size;
    let mut args: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-copyts"]
        .map(str::to_owned)
        .to_vec();
    // `-copyts` keeps the source's own times, so the selection below
    // compares the same times the RPU listing gave each picture.
    let select = match start {
        Some(PixelStart { seek, from }) => {
            args.extend([
                "-noaccurate_seek".to_owned(),
                "-ss".to_owned(),
                format!("{:.6}", seek.max(0.0)),
            ]);
            format!("select=gte(t\\,{from:.9}),")
        }
        None => String::new(),
    };
    args.extend(
        [
            // Before `-i`: after it, `-threads` binds to the raw output.
            "-filter_threads",
            "1",
            "-threads",
            &threads.to_string(),
            "-i",
            input,
            "-map",
            &format!("0:{stream}"),
            "-an",
            "-sn",
            "-dn",
            "-fps_mode",
            "passthrough",
            "-vf",
            &format!(
                "{select}scale={width}:{height}:flags=neighbor:in_range=limited:out_range=full:\
                 in_color_matrix=bt2020,format=gbrp10le"
            ),
            "-f",
            "rawvideo",
            "pipe:1",
        ]
        .map(str::to_owned),
    );
    args
}

/// One generated shot: pictures presenting in `[first_pts, end_pts)` carry
/// `payload`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedShot {
    pub first_pts: i64,
    pub end_pts: i64,
    pub payload: Vec<u8>,
}

/// The pixel read's frames folded into shots.
pub struct GenerationScan {
    pictures: Vec<i64>,
    starts: Vec<usize>,
    pixels: usize,
    table: PqTable,
    frame: usize,
    shot: usize,
    scene: SceneStatistics,
    shots: Vec<GeneratedShot>,
    planes: [Vec<u32>; 3],
}

impl GenerationScan {
    pub fn new(pictures: Vec<i64>, marks: &[Option<ShotMark>], size: (u32, u32)) -> Self {
        let starts = shot_starts(marks);
        let pixels = size.0 as usize * size.1 as usize;
        Self {
            pictures,
            starts,
            pixels,
            table: PqTable::ten_bit(),
            frame: 0,
            shot: 0,
            scene: SceneStatistics::new(),
            shots: Vec::new(),
            planes: [vec![0; pixels], vec![0; pixels], vec![0; pixels]],
        }
    }

    /// Bytes in one frame of the pixel read.
    pub fn frame_bytes(&self) -> usize {
        self.pixels * 2 * 3
    }

    /// Continue a scan whose first `shots.len()` shots an earlier pixel read
    /// finished: the next frame is the picture at `frame`, the first of the
    /// next shot. Refused when the two do not describe a shot boundary of
    /// this title.
    pub fn resume_at(&mut self, frame: usize, shots: Vec<GeneratedShot>) -> Result<(), String> {
        let shot = shots.len();
        let starts_shot = self.starts.get(shot) == Some(&frame) && shot > 0;
        let joins = shots.last().map(|last| last.end_pts) == self.pictures.get(frame).copied();
        if !starts_shot || !joins || self.frame != 0 {
            return Err(format!("no shot of this title starts at picture {frame}"));
        }
        self.frame = frame;
        self.shot = shot;
        self.shots = shots;
        Ok(())
    }

    /// Where a pixel read continuing this scan starts: `None` at the first
    /// picture. `time_base` is the RPU listing's, in which the pictures'
    /// times are given; `stream_start` is the video stream's first time in
    /// seconds, as probed.
    pub fn resume_start(&self, time_base: (u32, u32), stream_start: f64) -> Option<PixelStart> {
        if self.frame == 0 {
            return None;
        }
        let seconds = |pts: i64| pts as f64 * f64::from(time_base.0) / f64::from(time_base.1);
        let at = seconds(*self.pictures.get(self.frame)?);
        let before = seconds(self.pictures[self.frame - 1]);
        // Halfway to the picture before: no rounding keeps that one or drops
        // this one. The seek lands on the keyframe at or before a second
        // earlier.
        let from = (at + before) / 2.0;
        Some(PixelStart {
            seek: from - stream_start - 1.0,
            from,
        })
    }

    /// The pictures folded in so far, counted from the title's first.
    pub fn frame(&self) -> usize {
        self.frame
    }

    /// The presentation time of the picture at `index`.
    pub fn picture(&self, index: usize) -> Option<i64> {
        self.pictures.get(index).copied()
    }

    /// The shots closed so far.
    pub fn shots(&self) -> &[GeneratedShot] {
        &self.shots
    }

    /// Close the current shot when its last picture has arrived and another
    /// shot follows: then the scan holds nothing but closed shots and can
    /// be resumed from here. `false`, and nothing changes, mid-shot or in
    /// the last shot.
    pub fn close_finished_shot(&mut self) -> Result<bool, String> {
        if self.starts.get(self.shot + 1) != Some(&self.frame) {
            return Ok(false);
        }
        self.close_shot()?;
        self.shot += 1;
        Ok(true)
    }

    /// Fold in the next frame, in presentation order.
    pub fn push_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        if frame.len() != self.frame_bytes() {
            return Err(format!(
                "a {}-byte frame, not {}",
                frame.len(),
                self.frame_bytes()
            ));
        }
        if self.frame >= self.pictures.len() {
            return Err("the pixel read produced more frames than the title has pictures".into());
        }
        if self.starts.get(self.shot + 1) == Some(&self.frame) {
            self.close_shot()?;
            self.shot += 1;
        }
        // gbrp10le: the G plane, then B, then R.
        for (plane, order) in [(1, 0), (2, 1), (0, 2)] {
            let bytes = &frame[order * self.pixels * 2..(order + 1) * self.pixels * 2];
            for (level, pair) in self.planes[plane].iter_mut().zip(bytes.chunks_exact(2)) {
                *level = self
                    .table
                    .level(u16::from_le_bytes([pair[0], pair[1]]) & 0x3FF);
            }
        }
        let [r, g, b] = &self.planes;
        self.scene.add_picture(r, g, b);
        self.frame += 1;
        Ok(())
    }

    fn close_shot(&mut self) -> Result<(), String> {
        let first = self.starts[self.shot];
        let end_index = self
            .starts
            .get(self.shot + 1)
            .copied()
            .unwrap_or(self.pictures.len());
        let payload = std::mem::take(&mut self.scene)
            .payload()
            .ok_or("a shot with no pixels")?;
        self.shots.push(GeneratedShot {
            first_pts: self.pictures[first],
            end_pts: self
                .pictures
                .get(end_index)
                .copied()
                .unwrap_or(self.pictures[end_index - 1] + 1),
            payload,
        });
        Ok(())
    }

    /// Every shot, once every picture's frame has arrived.
    pub fn finish(mut self) -> Result<Vec<GeneratedShot>, String> {
        if self.frame != self.pictures.len() {
            return Err(format!(
                "the pixel read produced {} frames for {} pictures",
                self.frame,
                self.pictures.len()
            ));
        }
        if self.pictures.is_empty() {
            return Ok(Vec::new());
        }
        self.close_shot()?;
        Ok(self.shots)
    }
}

#[cfg(test)]
#[path = "hdr10plus_scan_tests.rs"]
mod tests;
