use super::*;
use crate::testfixtures;

#[test]
fn the_proxy_keeps_at_least_half_the_width_and_never_upscales() {
    assert_eq!(proxy_size(3840, 2160), Some((1920, 1080)));
    assert_eq!(proxy_size(1920, 800), Some((960, 400)));
    assert_eq!(proxy_size(640, 360), Some((640, 360)));
    assert_eq!(proxy_size(1, 1), None);
}

fn run(args: &[String]) -> Vec<u8> {
    testfixtures::run(std::process::Command::new(testfixtures::ffmpeg()).args(args))
}

/// Both reads of a real title: every picture listed, one decoded frame each,
/// shots cut where the marks say, and every shot's message valid ST 2094-40.
#[test]
fn a_title_scan_pairs_every_frame_with_its_picture_and_writes_each_shot() {
    testfixtures::require_ffmpeg();
    let source = testfixtures::source("open-gop");
    let input = source.to_string_lossy().into_owned();
    let reads = rpu_reads(&input, 0, 12.0);
    let listing = parse_rpu_listing(&String::from_utf8_lossy(&run(&reads.listing)))
        .expect("a readable listing");
    let (pictures, marks) = rpu_marks(&listing, &run(&reads.payloads)).expect("consistent reads");
    assert!(pictures.len() > 200);
    assert!(
        marks.iter().all(Option::is_none),
        "the fixture carries no RPUs"
    );

    // Force two shots: a refresh every 100 pictures marks cuts.
    let forced: Vec<_> = (0..pictures.len())
        .map(|index| {
            Some(ShotMark {
                level1: None,
                refresh: index > 0 && index % 100 == 0,
            })
        })
        .collect();
    let size = proxy_size(640, 360).expect("size");
    let mut scan = GenerationScan::new(pictures.clone(), &forced, size);
    let frames = run(&proxy_decode_args(&input, 0, size, None, 1));
    assert_eq!(frames.len() % scan.frame_bytes(), 0);
    for frame in frames.chunks_exact(scan.frame_bytes()) {
        scan.push_frame(frame).expect("a frame per picture");
    }
    let shots = scan.finish().expect("every picture has its frame");
    let starts = crate::hdr10plus_gen::shot_starts(&forced);
    assert_eq!(shots.len(), starts.len());
    for (shot, start) in shots.iter().zip(&starts) {
        assert_eq!(shot.first_pts, pictures[*start]);
        assert!(shot.end_pts > shot.first_pts);
        assert!(crate::fmp4::is_st2094_40(&shot.payload));
    }
    for pair in shots.windows(2) {
        assert_eq!(pair[0].end_pts, pair[1].first_pts, "shots tile the title");
    }

    // A read stopped at a shot boundary and resumed from there, across the
    // open GOPs (keyframes every 42 pictures, cuts every 100), folds exactly
    // the frames of the straight read.
    let probed: serde_json::Value = serde_json::from_slice(&testfixtures::run(
        std::process::Command::new(testfixtures::ffprobe())
            .args(["-v", "error", "-show_streams", "-of", "json"])
            .arg(&source),
    ))
    .expect("probe");
    let stream_start = probed["streams"][0]["start_time"]
        .as_str()
        .and_then(|start| start.parse::<f64>().ok())
        .unwrap_or(0.0);
    let mut resumed = GenerationScan::new(pictures.clone(), &forced, size);
    let mut stops = 0;
    loop {
        let start = resumed.resume_start(listing.time_base, stream_start);
        assert_eq!(start.is_some(), stops > 0);
        let frames = run(&proxy_decode_args(&input, 0, size, start, 2));
        let mut stopped = None;
        for frame in frames.chunks_exact(resumed.frame_bytes()) {
            resumed.push_frame(frame).expect("a frame per picture");
            if resumed.close_finished_shot().expect("a shot closes") {
                stopped = Some((resumed.frame(), resumed.shots().to_vec()));
                break;
            }
        }
        let Some((frame, kept)) = stopped else {
            break;
        };
        stops += 1;
        resumed = GenerationScan::new(pictures.clone(), &forced, size);
        resumed.resume_at(frame, kept).expect("a shot boundary");
    }
    assert_eq!(stops, starts.len() - 1);
    assert_eq!(
        resumed.finish().expect("every picture has its frame"),
        shots
    );
    // A resume that is not a shot boundary is refused.
    let mut misplaced = GenerationScan::new(pictures.clone(), &forced, size);
    assert!(misplaced.resume_at(50, shots[..1].to_vec()).is_err());

    // One frame short is refused.
    let mut short = GenerationScan::new(pictures, &forced, size);
    for frame in frames.chunks_exact(short.frame_bytes()).skip(1) {
        short.push_frame(frame).expect("frame");
    }
    assert!(short.finish().is_err());
}
