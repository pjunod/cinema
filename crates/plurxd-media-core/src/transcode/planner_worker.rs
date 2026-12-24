//! Private synchronous child protocol for admitted probe processing.
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::fd::{FromRawFd, RawFd};

use plurx_core::adaptive_resources::runtime::planning_probe::{
    PLANNER_WORKER_MAX_HELD_BYTES as MAX_HELD_BYTES,
    PLANNER_WORKER_MAX_STORED_BYTES as MAX_STORED_BYTES, PLANNER_WORKER_REPLY_BYTES as REPLY_BYTES,
    PLANNER_WORKER_REQUEST_HEADER_BYTES as HEADER_BYTES,
};
use plurx_core::transcode::{
    CopyVideoProbeFacts, CopyVideoProbeSource, VodFrameGrid, VodSourceClock,
};

#[path = "planner_worker/recipe.rs"]
mod recipe;
#[path = "planner_worker/recipe_input.rs"]
pub(super) mod recipe_input;
pub(super) use recipe::RecipeRequestFrame;

const WORKER_ARG: &str = "--plurx-owned-planner-worker-v2";
const INPUT_FD: RawFd = 3;
const REQUEST_MAGIC: [u8; 4] = *b"PPW2";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProbeFacts {
    pub(crate) source_clock: VodSourceClock,
    pub(crate) grid: VodFrameGrid,
    pub(crate) copy_video: CopyVideoProbeFacts,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(crate) enum ProbeRefusal {
    MalformedComparison = 1,
    SourceChanged = 2,
    SourceClock = 3,
    FrameCadence = 4,
}

impl ProbeRefusal {
    pub(crate) fn into_recipe_error(self) -> String {
        let (code, message) = match self {
            Self::MalformedComparison => (
                "vod_source_rescan_required",
                "the stored and held probes could not be compared; reanalyze this item before playback",
            ),
            Self::SourceChanged => (
                "vod_source_rescan_required",
                "the stored probe differs from the source; reanalyze this item before playback",
            ),
            Self::SourceClock => (
                "vod_source_rescan_required",
                "the held source has no usable clock; reanalyze this item before playback",
            ),
            Self::FrameCadence => (
                "vod_frame_cadence_unknown",
                "the source probe has no usable video cadence; rescan the file",
            ),
        };
        crate::transcode::vod_refusal_error(code, message)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProbeReply {
    pub(crate) admitted_on_reporter_drift: bool,
    pub(crate) result: Result<ProbeFacts, ProbeRefusal>,
}

#[cfg(test)]
pub(crate) fn write_request(
    mut output: impl Write,
    stored: &str,
    held: &str,
    source: CopyVideoProbeSource,
) -> io::Result<()> {
    check_lengths(stored.len(), held.len())?;
    output.write_all(&REQUEST_MAGIC)?;
    output.write_all(&(stored.len() as u32).to_le_bytes())?;
    output.write_all(&(held.len() as u32).to_le_bytes())?;
    output.write_all(&[u8::from(source.is_hevc)])?;
    output.write_all(&source.size.to_le_bytes())?;
    output.write_all(&source.mtime.to_le_bytes())?;
    output.write_all(stored.as_bytes())?;
    output.write_all(held.as_bytes())
}

fn invalid_frame() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid planner worker frame")
}

fn check_lengths(stored: usize, held: usize) -> io::Result<()> {
    if stored <= MAX_STORED_BYTES && held <= MAX_HELD_BYTES {
        Ok(())
    } else {
        Err(invalid_frame())
    }
}

fn run(mut input: impl Read, size: u64, mut output: impl Write) -> io::Result<()> {
    let mut header = [0; HEADER_BYTES];
    input.read_exact(&mut header)?;
    if header[..4] != REQUEST_MAGIC || header[12] > 1 {
        return Err(invalid_frame());
    }
    let stored_len = u32::from_le_bytes(
        header[4..8]
            .try_into()
            .expect("checked planner frame field length"),
    ) as usize;
    let held_len = u32::from_le_bytes(
        header[8..12]
            .try_into()
            .expect("checked planner frame field length"),
    ) as usize;
    check_lengths(stored_len, held_len)?;
    if size != (HEADER_BYTES + stored_len + held_len) as u64 {
        return Err(invalid_frame());
    }
    let mut body = vec![0; stored_len + held_len];
    input.read_exact(&mut body)?;
    let (stored, held) = body.split_at(stored_len);
    let stored = std::str::from_utf8(stored).map_err(|_| invalid_frame())?;
    let held = std::str::from_utf8(held).map_err(|_| invalid_frame())?;
    let source = CopyVideoProbeSource {
        is_hevc: header[12] == 1,
        size: i64::from_le_bytes(
            header[13..21]
                .try_into()
                .expect("checked planner frame field length"),
        ),
        mtime: i64::from_le_bytes(
            header[21..29]
                .try_into()
                .expect("checked planner frame field length"),
        ),
    };
    output.write_all(&encode_reply(plan_probe(stored, held, source)))?;
    output.flush()
}

fn plan_probe(stored: &str, held: &str, source: CopyVideoProbeSource) -> ProbeReply {
    let comparison = match crate::ffmpeg::compare_probe_documents(stored, held) {
        Ok(comparison) if comparison.same => comparison,
        Ok(_) => {
            return ProbeReply {
                admitted_on_reporter_drift: false,
                result: Err(ProbeRefusal::SourceChanged),
            };
        }
        Err(_) => {
            return ProbeReply {
                admitted_on_reporter_drift: false,
                result: Err(ProbeRefusal::MalformedComparison),
            };
        }
    };
    let result = (|| {
        let source_clock = crate::transcode::source_preparation::held_source_clock(held)
            .map_err(|_| ProbeRefusal::SourceClock)?;
        let grid = crate::vodencode::frame_grid(Some(stored)).ok_or(ProbeRefusal::FrameCadence)?;
        let copy_video = CopyVideoProbeFacts::from_probe(source, Some(stored));
        Ok(ProbeFacts {
            source_clock,
            grid,
            copy_video,
        })
    })();
    ProbeReply {
        admitted_on_reporter_drift: comparison.admitted_on_reporter_drift,
        result,
    }
}

fn encode_reply(reply: ProbeReply) -> [u8; REPLY_BYTES] {
    let mut bytes = [0; REPLY_BYTES];
    bytes[1] = u8::from(reply.admitted_on_reporter_drift);
    match reply.result {
        Ok(facts) => {
            bytes[2] = u8::from(matches!(
                facts.source_clock,
                VodSourceClock::ReportedOrigin(_)
            ));
            bytes[3..11].copy_from_slice(&facts.source_clock.origin_microseconds().to_le_bytes());
            bytes[11..15].copy_from_slice(&facts.grid.numerator.to_le_bytes());
            bytes[15..19].copy_from_slice(&facts.grid.denominator.to_le_bytes());
            bytes[19] = u8::from(facts.copy_video.promotes_parameter_sets)
                | (u8::from(facts.copy_video.retains_parameter_sets) << 1)
                | (u8::from(facts.copy_video.enhancement_track.is_some()) << 2);
            bytes[20..24].copy_from_slice(
                &facts
                    .copy_video
                    .packet_clock_timescale
                    .unwrap_or(0)
                    .to_le_bytes(),
            );
            bytes[24] = facts.copy_video.enhancement_track.unwrap_or(0);
        }
        Err(reason) => bytes[0] = reason as u8,
    }
    bytes
}

pub(crate) fn decode_reply(bytes: &[u8], source: CopyVideoProbeSource) -> io::Result<ProbeReply> {
    if bytes.len() != REPLY_BYTES || bytes[1] > 1 {
        return Err(invalid_frame());
    }
    let admitted_on_reporter_drift = bytes[1] == 1;
    let result = if bytes[0] == 0 {
        let origin = i64::from_le_bytes(
            bytes[3..11]
                .try_into()
                .expect("checked planner frame field length"),
        );
        let source_clock = match bytes[2] {
            0 if origin == 0 => VodSourceClock::ProducerDefaultZero,
            1 if origin != i64::MIN => VodSourceClock::ReportedOrigin(origin),
            _ => return Err(invalid_frame()),
        };
        let numerator = u32::from_le_bytes(
            bytes[11..15]
                .try_into()
                .expect("checked planner frame field length"),
        );
        let denominator = u32::from_le_bytes(
            bytes[15..19]
                .try_into()
                .expect("checked planner frame field length"),
        );
        let grid = VodFrameGrid::new(numerator, denominator)
            .filter(|grid| grid.numerator == numerator && grid.denominator == denominator)
            .ok_or_else(invalid_frame)?;
        let copy_flags = bytes[19];
        let timescale = match u32::from_le_bytes(
            bytes[20..24]
                .try_into()
                .expect("checked planner frame field length"),
        ) {
            0 => None,
            value if value >= 10_000 => Some(value),
            _ => return Err(invalid_frame()),
        };
        let enhancement_track = (copy_flags & 4 != 0).then_some(bytes[24]);
        if copy_flags > 7
            || (!source.is_hevc && copy_flags != 0)
            || (enhancement_track.is_none() && bytes[24] != 0)
        {
            return Err(invalid_frame());
        }
        Ok(ProbeFacts {
            source_clock,
            grid,
            copy_video: CopyVideoProbeFacts {
                promotes_parameter_sets: copy_flags & 1 != 0,
                retains_parameter_sets: copy_flags & 2 != 0,
                packet_clock_timescale: timescale,
                enhancement_track,
            },
        })
    } else {
        if bytes[2..].iter().any(|byte| *byte != 0) {
            return Err(invalid_frame());
        }
        Err(match bytes[0] {
            1 if !admitted_on_reporter_drift => ProbeRefusal::MalformedComparison,
            2 if !admitted_on_reporter_drift => ProbeRefusal::SourceChanged,
            3 => ProbeRefusal::SourceClock,
            4 => ProbeRefusal::FrameCadence,
            _ => return Err(invalid_frame()),
        })
    };
    Ok(ProbeReply {
        admitted_on_reporter_drift,
        result,
    })
}

pub fn dispatch() -> Option<io::Result<()>> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(WORKER_ARG)) {
        return None;
    }
    if args.next().is_some() {
        return Some(Err(invalid_frame()));
    }
    Some(run_inherited())
}

fn run_inherited() -> io::Result<()> {
    // SAFETY: F_GETFL and F_GET_SEALS inspect the fixed inherited descriptor;
    // no pointer or mutable Rust storage is passed to either fcntl.
    let flags = unsafe { libc::fcntl(INPUT_FD, libc::F_GETFL) };
    let seals = unsafe { libc::fcntl(INPUT_FD, libc::F_GET_SEALS) };
    let required = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    if flags < 0
        || flags & libc::O_ACCMODE != libc::O_RDONLY
        || seals < 0
        || seals & required != required
    {
        return Err(invalid_frame());
    }
    // SAFETY: the checks above established an open, sealed file descriptor.
    // This bootstrap owns fd 3 and never hands out a second owning handle.
    let mut input = unsafe { File::from_raw_fd(INPUT_FD) };
    let metadata = input.metadata()?;
    if !metadata.is_file() {
        return Err(invalid_frame());
    }
    input.rewind()?;
    let mut magic = [0; 4];
    input.read_exact(&mut magic)?;
    input.rewind()?;
    let output = io::stdout().lock();
    if matches!(&magic, b"RPD1" | b"RPH1") {
        return plurx_core::process::fixed_probe::run_raw_planner_document_worker(
            input,
            metadata.len(),
            output,
        );
    }
    if &magic == b"PPW3" {
        return recipe::run(input, metadata.len(), output);
    }
    if metadata.len() > (HEADER_BYTES + MAX_STORED_BYTES + MAX_HELD_BYTES) as u64 {
        return Err(invalid_frame());
    }
    run(input, metadata.len(), output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_worker_frame_preserves_results_and_rejects_trailing_input() {
        let document = r#"{"format":{"start_time":"-0.021333"},"streams":[{"codec_type":"video","avg_frame_rate":"24000/1001"}]}"#;
        let source = CopyVideoProbeSource {
            is_hevc: false,
            size: 7,
            mtime: 11,
        };
        let mut frame = Vec::new();
        write_request(&mut frame, document, document, source)
            .expect("valid planner regression fixture");
        let mut reply = Vec::new();
        run(frame.as_slice(), frame.len() as u64, &mut reply)
            .expect("valid planner regression fixture");
        assert_eq!(
            decode_reply(&reply, source).expect("valid planner regression fixture"),
            ProbeReply {
                admitted_on_reporter_drift: false,
                result: Ok(ProbeFacts {
                    source_clock: VodSourceClock::ReportedOrigin(-21_333),
                    grid: VodFrameGrid::new(24_000, 1_001)
                        .expect("valid planner regression fixture"),
                    copy_video: CopyVideoProbeFacts {
                        promotes_parameter_sets: false,
                        retains_parameter_sets: false,
                        packet_clock_timescale: None,
                        enhancement_track: None,
                    },
                }),
            }
        );

        let invalid_clock_and_cadence = r#"{"format":{"start_time":false},"streams":[]}"#;
        assert_eq!(
            plan_probe(invalid_clock_and_cadence, invalid_clock_and_cadence, source).result,
            Err(ProbeRefusal::SourceClock),
        );
        frame.push(0);
        assert!(run(frame.as_slice(), frame.len() as u64, io::sink()).is_err());
    }

    #[test]
    fn probe_worker_projects_copy_video_from_the_exact_scanner_revision() {
        use plurx_core::transcode::hevc_census::{Census, Verdict, PROBE_KEY, REVISION};

        let source = CopyVideoProbeSource {
            is_hevc: true,
            size: 42,
            mtime: -73,
        };
        let census = Census {
            revision: REVISION,
            verdict: Verdict::Varying,
            size: source.size,
            mtime: source.mtime,
            samples: 7,
            differing: 1,
            index_attempts: 0,
            reader: 0,
        };
        let document = serde_json::json!({
            "format": {},
            "streams": [
                {
                    "codec_type": "video",
                    "disposition": {"attached_pic": 1},
                    "extradata_size": 24,
                    "time_base": "1/1000"
                },
                {
                    "codec_type": "video",
                    "avg_frame_rate": "24/1",
                    "extradata_size": 23,
                    "time_base": "1/90000"
                }
            ],
            (PROBE_KEY): census,
        })
        .to_string();

        for (source, promotion, retention) in [
            (source, true, true),
            (
                CopyVideoProbeSource {
                    mtime: 15,
                    ..source
                },
                true,
                false,
            ),
            (CopyVideoProbeSource { size: 17, ..source }, true, false),
            (
                CopyVideoProbeSource {
                    is_hevc: false,
                    ..source
                },
                false,
                false,
            ),
        ] {
            let mut frame = Vec::new();
            write_request(&mut frame, &document, &document, source)
                .expect("valid planner regression fixture");
            let mut reply = Vec::new();
            run(frame.as_slice(), frame.len() as u64, &mut reply)
                .expect("valid planner regression fixture");
            let facts = decode_reply(&reply, source)
                .expect("valid planner regression fixture")
                .result
                .expect("valid planner regression fixture")
                .copy_video;
            assert_eq!(
                facts,
                CopyVideoProbeFacts {
                    promotes_parameter_sets: promotion,
                    retains_parameter_sets: retention,
                    packet_clock_timescale: Some(16_000),
                    enhancement_track: None,
                }
            );
            assert_eq!(
                facts,
                CopyVideoProbeFacts::from_probe(source, Some(&document))
            );
            reply[19] |= 0x80;
            assert!(decode_reply(&reply, source).is_err());
            frame[12] = 2;
            assert!(run(frame.as_slice(), frame.len() as u64, io::sink()).is_err());
        }
    }
}
