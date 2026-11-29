use super::*;
use crate::fmp4::{FragmentReader, Hdr10PlusTimeline, Unit};
use crate::testfixtures;

/// Every picture of the HDR10+ fixture, with its message, in presentation
/// order; the fixture tags each message with its picture's own time.
fn source_frames() -> (Hdr10PlusFrames, Vec<(i64, Vec<u8>)>, u32) {
    let bytes = std::fs::read(testfixtures::hdr10plus_source()).expect("fixture");
    let mut reader = FragmentReader::new();
    reader.push(&bytes);
    let mut init = None;
    let mut pictures = Vec::new();
    while let Some(unit) = reader.next_unit().expect("fixture parses") {
        match unit {
            Unit::Init(parsed) => init = Some(parsed),
            Unit::Fragment(fragment) => {
                let video = init.as_ref().and_then(|init| init.video()).expect("video");
                let track = fragment.track(video.id).expect("video fragment");
                let mut dts = track.base_decode_time as i64;
                for (sample, bytes) in fragment.samples_with_bytes(video.id) {
                    let message = crate::fmp4::sample_st2094_40(bytes.expect("sample"), 4)
                        .expect("parses")
                        .expect("tagged");
                    pictures.push((dts + sample.cto, message));
                    dts += i64::from(sample.duration);
                }
            }
            Unit::Trailer => {}
        }
    }
    let timescale = init
        .as_ref()
        .and_then(|init| init.video())
        .expect("video")
        .timescale;
    pictures.sort_by_key(|(pts, _)| *pts);
    let mut timeline = Hdr10PlusTimeline::new((1, timescale));
    for (pts, message) in &pictures {
        timeline
            .insert(*pts, message)
            .expect("one message per picture");
    }
    (timeline.freeze(), pictures, timescale)
}

/// The production rolling re-encode recipe, re-encoding the fixture to HEVC
/// from `start_seconds`, with an `fps` filter put in front when given.
fn rolling_reencode(start_seconds: f64, fps: Option<(u32, u32)>) -> Vec<u8> {
    let mut file = testfixtures::hevc_media_file(testfixtures::hdr10plus_source());
    file.audio_streams.clear();
    file.container = Some("mp4".into());
    file.hdr = Some("hdr10".into());
    file.hdr_format = Some("HDR10+".into());
    let options = super::super::TranscodeOptions {
        output_codec: Some(super::super::encoder::VideoCodec::Hevc),
        target_height: 360,
        start_seconds,
        pipeline: super::super::Pipeline::Hdr10Passthrough,
        ..Default::default()
    };
    let mut args = super::super::hls_args_inner(
        Some(&file),
        &file.path.to_string_lossy(),
        super::super::Encoder::Software,
        &options,
        super::super::Pacing::unpaced(),
        "unused",
        Some(false),
        None,
        super::super::DiagnosticLogging::Legacy,
        super::super::RollingMuxer::FragmentedMp4,
    );
    if let Some((num, den)) = fps {
        let graph = args
            .iter()
            .position(|arg| arg == "-vf")
            .map(|at| at + 1)
            .expect("a video graph");
        args[graph] = format!("fps={num}/{den},{}", args[graph]);
    }
    testfixtures::run(std::process::Command::new(testfixtures::ffmpeg()).args(&args))
}

fn format_start_seconds() -> f64 {
    let probe = testfixtures::run(
        std::process::Command::new(testfixtures::ffprobe())
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=start_time",
                "-of",
                "csv=p=0",
            ])
            .arg(testfixtures::hdr10plus_source()),
    );
    String::from_utf8_lossy(&probe)
        .trim()
        .parse()
        .unwrap_or(0.0)
}

/// The output's pictures: their presentation times, in presentation order,
/// and the first fragment's earliest one.
fn output_pictures(stream: &[u8]) -> (u32, Vec<i128>, i128) {
    let mut reader = FragmentReader::new();
    reader.push(stream);
    let mut init = None;
    let mut pictures = Vec::new();
    let mut first = None;
    while let Some(unit) = reader.next_unit().expect("output parses") {
        match unit {
            Unit::Init(parsed) => init = Some(parsed),
            Unit::Fragment(fragment) => {
                let video = init.as_ref().and_then(|init| init.video()).expect("video");
                let track = fragment.track(video.id).expect("video fragment");
                let mut dts = i128::from(track.base_decode_time);
                let mut earliest = None::<i128>;
                for sample in track.samples() {
                    let pts = dts + i128::from(sample.cto);
                    earliest = Some(earliest.map_or(pts, |at| at.min(pts)));
                    pictures.push(pts);
                    dts += i128::from(sample.duration);
                }
                first = first.or(earliest);
            }
            Unit::Trailer => {}
        }
    }
    pictures.sort_unstable();
    let timescale = init
        .as_ref()
        .and_then(|init| init.video())
        .expect("video")
        .timescale;
    (timescale, pictures, first.expect("a fragment"))
}

/// A real rolling re-encode after a seek: the MP4 muxer makes the output
/// constant-rate on the stream's own frame rate, so with no `fps` filter the
/// k-th output picture shows the k-th source picture the seek kept, and the
/// clock on that grid, bound on the first fragment, gives each its own
/// source message.
#[test]
fn a_rolling_reencode_maps_each_picture_to_the_source_picture_it_shows() {
    // On a keyframe, and between two (the accurate seek decodes and drops).
    for start_ms in [3_000, 2_500] {
        reencode_maps_each_picture(start_ms);
    }
}

fn reencode_maps_each_picture(start_ms: i64) {
    testfixtures::require_ffmpeg();
    let (frames, source, source_timescale) = source_frames();
    let (timescale, output, first) =
        output_pictures(&rolling_reencode(start_ms as f64 / 1000.0, None));
    let mut clock = RollingReencodeClock::new(
        timescale,
        (1, source_timescale),
        start_ms,
        format_start_seconds(),
        Some((24, 1)),
    )
    .expect("clock");
    clock.bind(&frames, first).expect("binds");
    let kept: Vec<_> = source
        .iter()
        .filter(|(pts, _)| *pts >= clock.shift())
        .collect();
    assert!(output.len() > 24, "{} pictures", output.len());
    for (index, presentation) in output.iter().enumerate() {
        let payload = clock
            .payload(&frames, *presentation)
            .expect("lands on a source picture")
            .expect("carries a message");
        assert_eq!(
            &payload[..],
            &kept[index].1[..],
            "{start_ms} ms: output picture {index}"
        );
    }
}

/// With an `fps` filter changing the rate, every output picture lands on the
/// grid and takes the message of the picture the filter shows there.
#[test]
fn a_rate_changing_rolling_reencode_stays_on_its_grid() {
    testfixtures::require_ffmpeg();
    let (frames, _, source_timescale) = source_frames();
    let rate = (30_000, 1_001);
    let (timescale, output, first) = output_pictures(&rolling_reencode(3.0, Some(rate)));
    let mut clock = RollingReencodeClock::new(
        timescale,
        (1, source_timescale),
        3_000,
        format_start_seconds(),
        Some(rate),
    )
    .expect("clock");
    clock.bind(&frames, first).expect("binds");
    let mut previous = None::<Vec<u8>>;
    let mut repeats = 0;
    for presentation in &output {
        let payload = clock
            .payload(&frames, *presentation)
            .expect("lands on the grid")
            .expect("carries a message")
            .to_vec();
        repeats += usize::from(previous.as_ref() == Some(&payload));
        previous = Some(payload);
    }
    // 24 fps shown at 29.97: about one picture in five is shown twice.
    assert!(
        repeats * 7 > output.len() && repeats * 3 < output.len(),
        "{repeats} of {}",
        output.len()
    );
}

/// A picture off every source picture, or off the grid, is refused rather
/// than given a neighbour's message.
#[test]
fn a_picture_off_the_source_is_refused() {
    let mut timeline = Hdr10PlusTimeline::new((1, 1_000));
    timeline
        .insert(0, &testfixtures::st2094_40(1))
        .expect("insert");
    timeline
        .insert(40, &testfixtures::st2094_40(2))
        .expect("insert");
    let frames = timeline.freeze();
    let mut clock = RollingReencodeClock::new(1_000, (1, 1_000), 0, 0.0, None).expect("clock");
    clock.bind(&frames, 0).expect("binds");
    assert!(clock.payload(&frames, 40).expect("on a picture").is_some());
    assert_eq!(
        clock.payload(&frames, 20),
        Err("hdr10plus_rolling_off_picture")
    );
    let mut grid =
        RollingReencodeClock::new(1_000, (1, 1_000), 0, 0.0, Some((25, 1))).expect("clock");
    grid.bind(&frames, 0).expect("binds");
    assert!(grid.payload(&frames, 40).is_ok());
    assert_eq!(grid.payload(&frames, 20), Err("hdr10plus_rolling_off_grid"));
}
