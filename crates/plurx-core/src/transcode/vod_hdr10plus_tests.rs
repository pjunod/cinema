use super::*;
use crate::testfixtures;

use crate::testfixtures::st2094_40;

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
    assert!(assemble_hdr10plus_span(Hdr10PlusCodec::Hevc, &listing, &[0; 9]).is_err());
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
    // A generation trimmed at frame 2 (83.416667 ms): FFmpeg parses the start
    // to 83416 us and rounds it to the 83 ms tick, so the 83 ms picture is
    // kept and frame 2 shows it.
    assert_eq!(at(2, 2 * 1001), Some(st2094_40(2)));
    // Trimmed at frame 3 (125.125 ms -> 125 ms): 125 ms is kept.
    assert_eq!(at(3, 3 * 1001), Some(st2094_40(3)));
    assert!(vod_hdr10plus_payload(&frames, grid, 1000, 0).is_err());
    // A timeline that never received a span has no time base: refused, not
    // divided by.
    let empty = Hdr10PlusTimeline::default().freeze();
    assert!(vod_hdr10plus_payload(&empty, grid, 1001, 0).is_err());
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
    let path = testfixtures::hdr10plus_source();
    let decoded = decoded_tags(&path);
    assert!(decoded.len() > 40);
    let input = path.to_string_lossy().into_owned();

    for (clock, origin_seconds) in [
        (VodSourceClock::ReportedOrigin(0), 0.0),
        (VodSourceClock::ReportedOrigin(250_000), 0.25),
    ] {
        let reads = hdr10plus_span_reads(&input, Hdr10PlusCodec::Hevc, clock, 0, 0.0, 60.0);
        let listing = parse_hdr10plus_listing(&String::from_utf8_lossy(&run(&reads.listing)))
            .expect("a readable listing");
        let timeline =
            assemble_hdr10plus_span(Hdr10PlusCodec::Hevc, &listing, &run(&reads.payloads))
                .expect("a consistent span");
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
}

#[test]
fn a_generated_timeline_gives_each_picture_its_shots_message() {
    use crate::transcode::hdr10plus_scan::GeneratedShot;
    let shots = [
        GeneratedShot {
            first_pts: 1000,
            end_pts: 1084,
            payload: st2094_40(1),
        },
        GeneratedShot {
            first_pts: 1084,
            end_pts: 1209,
            payload: st2094_40(2),
        },
    ];
    let listing = Hdr10PlusListing {
        time_base: (1, 1000),
        // Film times under a one-second origin: source 1000, 1042, 1083, 1125, 1250.
        pictures: vec![0, 42, 83, 125, 250],
        sei_packets: vec![],
    };
    let frames = generated_span_timeline(
        &listing,
        VodSourceClock::ReportedOrigin(1_000_000),
        (1, 1000),
        &shots,
    )
    .expect("same time base")
    .freeze();
    let at = |pts| frames.presenting_at(pts, 0).map(|payload| payload.to_vec());
    assert_eq!(at(0), Some(st2094_40(1)));
    assert_eq!(
        at(83),
        Some(st2094_40(1)),
        "the last picture before the cut"
    );
    assert_eq!(at(125), Some(st2094_40(2)));
    assert_eq!(at(250), None, "past the last shot nothing is invented");
    assert_eq!(frames.pictures(), 5);
    assert!(generated_span_timeline(
        &listing,
        VodSourceClock::ReportedOrigin(0),
        (1, 90_000),
        &shots
    )
    .is_err());
}
