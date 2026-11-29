use super::*;
use crate::fmp4::{self, FragmentReader, SampleTime, Unit};
use crate::testfixtures;

/// One-window ST 2094-40 message whose average_maxrgb is `tag`, written from
/// the standard's syntax (see `fmp4::hdr10plus` tests for the field list).
fn st2094_40(tag: u32) -> Vec<u8> {
    let mut bits: Vec<(u32, u32)> = vec![
        (0xB5, 8),
        (0x003C, 16),
        (0x0001, 16),
        (4, 8),
        (1, 8),
        (1, 2),
        (1000, 27),
        (0, 1),
        (tag, 17),
        (50_000, 17),
        (40_000, 17),
        (tag, 17),
        (2, 4),
        (1, 7),
        (100, 17),
        (99, 7),
        (90_000, 17),
        (0, 10),
        (0, 1),
        (0, 1),
        (0, 1),
    ];
    let mut out = Vec::new();
    let mut used = 0u32;
    for (value, width) in bits.drain(..) {
        for bit in (0..width).rev() {
            if used.is_multiple_of(8) {
                out.push(0);
            }
            let last = out.last_mut().expect("a byte was pushed");
            *last |= (((value >> bit) & 1) as u8) << (7 - used % 8);
            used += 1;
        }
    }
    out
}

#[test]
fn a_listing_separates_pictures_from_sei_packets() {
    let framecrc = "#format: frame checksums\n#version: 2\n#hash: CRC32\n\
        #tb 0: 1/24000\n#media_type 0: video\n#tb 1: 1/24000\n#media_type 1: video\n\
        0,     -13920,     -13920,      919,    10341, 0x75b18fba, F=0x5\n\
        1,     -13920,     -13920,      919,     2405, 0xf2df4487, F=0x5\n\
        0,     -13001,     -12001,     1001,     5359, 0x44c06c4c, F=0x4\n";
    let listing = parse_hdr10plus_listing(framecrc).expect("a well-formed listing");
    assert_eq!(listing.time_base, (1, 24_000));
    assert_eq!(listing.pictures, [-13920, -12001]);
    assert_eq!(listing.sei_packets, [(-13920, 2405)]);

    let disagreeing = "#tb 0: 1/24000\n#tb 1: 1/1000\n0, 0, 0, 1, 1, 0x0\n1, 0, 0, 1, 1, 0x0\n";
    assert!(parse_hdr10plus_listing(disagreeing).is_err());
}

#[test]
fn a_payload_read_that_disagrees_with_its_listing_is_refused() {
    let listing = Hdr10PlusListing {
        time_base: (1, 1000),
        pictures: vec![0, 42],
        sei_packets: vec![(0, 10)],
    };
    assert!(assemble_hdr10plus_span(&listing, &[0; 9]).is_err());
}

#[test]
fn an_encoded_frame_maps_through_the_trim_and_the_fps_grid() {
    let mut timeline = Hdr10PlusTimeline::new((1, 1000));
    for (tag, pts) in [0i64, 42, 83, 125].into_iter().enumerate() {
        timeline
            .insert(pts, &st2094_40(tag as u32))
            .expect("a well-formed test value");
    }
    let frames = timeline.freeze();
    let grid = VodFrameGrid::new(24_000, 1001).expect("an NTSC grid");
    let at = |frame: u64, first: u64| {
        vod_hdr10plus_payload(&frames, grid, frame * 1001, first)
            .expect("on the grid")
            .map(|payload| payload.to_vec())
    };
    assert_eq!(at(1, 0), Some(st2094_40(1)));
    assert_eq!(at(3, 0), Some(st2094_40(3)));
    // A generation trimmed at frame 2 (83.4 ms) keeps 125 ms onward; 83 ms is
    // before the trim, so frame 2 repeats the first kept picture.
    assert_eq!(at(2, 2 * 1001), Some(st2094_40(3)));
    assert!(vod_hdr10plus_payload(&frames, grid, 1000, 0).is_err());
}

fn read(stream: &[u8]) -> (fmp4::Init, Vec<fmp4::Fragment>) {
    let mut reader = FragmentReader::new();
    reader.push(stream);
    let mut init = None;
    let mut fragments = Vec::new();
    while let Some(unit) = reader.next_unit().expect("parsing the pipe") {
        match unit {
            Unit::Init(parsed) => init = Some(parsed),
            Unit::Fragment(fragment) => fragments.push(fragment),
            Unit::Trailer => {}
        }
    }
    (init.expect("the pipe carried an init"), fragments)
}

/// An HDR10+ source file whose every picture's payload is tagged with its own
/// presentation time, as a real B-frame HEVC stream with audio.
fn hdr10plus_source(path: &std::path::Path) {
    let (init, mut fragments) = read(&testfixtures::pipe("open-gop"));
    let mut bytes = init.bytes.clone();
    for fragment in &mut fragments {
        fmp4::write_st2094_40_fragment(fragment, &init, |time: SampleTime| {
            let tag = u32::try_from(time.presentation()).expect("small fixture") % 100_000;
            Ok(Some(Arc::from(st2094_40(tag))))
        })
        .expect("writes");
        bytes.extend_from_slice(&fragment.bytes);
    }
    std::fs::write(path, bytes).expect("writing the fixture");
}

fn run(args: &[String]) -> Vec<u8> {
    testfixtures::run(std::process::Command::new(testfixtures::ffmpeg()).args(args))
}

/// FFmpeg's own decode of the source: each frame's presentation time and the
/// average_maxrgb its HDR10+ side data carries.
fn decoded_tags(path: &std::path::Path) -> Vec<(i64, String)> {
    let probe = testfixtures::run(
        std::process::Command::new(testfixtures::ffprobe())
            .args(["-v", "error", "-select_streams", "v:0", "-show_frames"])
            .args(["-show_entries", "frame=pts:frame_side_data", "-of", "json"])
            .arg(path),
    );
    let probe: serde_json::Value = serde_json::from_slice(&probe).expect("ffprobe json");
    probe["frames"]
        .as_array()
        .expect("frames")
        .iter()
        .map(|frame| {
            let side = frame["side_data_list"]
                .as_array()
                .and_then(|list| {
                    list.iter().find(|sd| {
                        sd["side_data_type"]
                            .as_str()
                            .is_some_and(|kind| kind.contains("2094-40"))
                    })
                })
                .expect("every fixture frame carries HDR10+");
            (
                frame["pts"].as_i64().expect("pts"),
                side["average_maxrgb"].as_str().expect("maxrgb").to_owned(),
            )
        })
        .collect()
}

/// Read a span of a real HDR10+ file the way a VOD generation does, under a
/// zero and a non-zero film origin, and check every picture against FFmpeg's
/// own decode of the file: the same pictures, at the same instants, each
/// with the payload FFmpeg parses for it.
#[test]
fn a_span_read_recovers_every_pictures_payload_at_its_film_time() {
    testfixtures::require_ffmpeg();
    let path = testfixtures::fixture_dir()
        .join(format!("hdr10plus-span-source-{}.mp4", std::process::id()));
    hdr10plus_source(&path);
    let decoded = decoded_tags(&path);
    assert!(decoded.len() > 40);
    let input = path.to_string_lossy().into_owned();

    for (clock, origin_seconds) in [
        (VodSourceClock::ReportedOrigin(0), 0.0),
        (VodSourceClock::ReportedOrigin(250_000), 0.25),
    ] {
        let reads = hdr10plus_span_reads(&input, clock, 0, 0.0, 60.0);
        let listing = parse_hdr10plus_listing(&String::from_utf8_lossy(&run(&reads.listing)))
            .expect("a readable listing");
        let timeline =
            assemble_hdr10plus_span(&listing, &run(&reads.payloads)).expect("a consistent span");
        let frames = timeline.freeze();
        assert_eq!(frames.pictures(), decoded.len());
        assert_eq!(frames.carrying(), decoded.len());
        let (num, den) = frames.time_base();
        let shift = (origin_seconds * f64::from(den) / f64::from(num)).round() as i64;
        for (pts, maxrgb) in &decoded {
            let payload = frames
                .presenting_at(pts - shift, 0)
                .unwrap_or_else(|| panic!("no payload at film {} (source {pts})", pts - shift));
            let tag = u32::try_from(*pts).expect("small") % 100_000;
            assert_eq!(**payload, st2094_40(tag)[..]);
            assert_eq!(maxrgb, &format!("{tag}/100000"));
        }
    }
    std::fs::remove_file(&path).ok();
}
