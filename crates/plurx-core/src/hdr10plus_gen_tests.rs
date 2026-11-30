use super::*;
use crate::fmp4::{self, FragmentReader, Unit};
use crate::testfixtures;
use std::sync::Arc;

#[test]
fn the_pq_eotf_matches_the_standards_worked_example() {
    assert_eq!(pq_to_linear(0.0), 0.0);
    assert!((pq_to_linear(1.0) - 1.0).abs() < 1e-12);
    // ST 2094-40 §4.6: 10-bit full-range code 0x302 linearises to 0.1008.
    assert!((pq_to_linear(f64::from(0x302) / 1023.0) - 0.1008).abs() < 5e-5);
    let table = PqTable::ten_bit();
    assert_eq!(table.level(0), 0);
    assert_eq!(table.level(1023), 100_000);
    // 0.10079: the standard's 0.1008 to four significant digits.
    assert_eq!(table.level(0x302), 10_079);
}

#[test]
fn a_scenes_percentiles_follow_the_ceiling_rank_rule() {
    // 10 000 pixels at levels 0..9999 (one each), in two pictures.
    let levels: Vec<u32> = (0..10_000).collect();
    let mut scene = SceneStatistics::new();
    scene.add_picture(&levels[..5000], &levels[..5000], &levels[..5000]);
    scene.add_picture(&levels[5000..], &levels[5000..], &levels[5000..]);
    assert_eq!(scene.pictures(), 2);
    // The ⌈n·J/100⌉-th smallest: rank 100 is level 99, rank 9998 is 9997.
    assert_eq!(scene.percentile(1, 100), 99);
    assert_eq!(scene.percentile(50, 100), 4999);
    assert_eq!(scene.percentile(9998, 10_000), 9997);
    // maxRGB is per pixel, MaxSCL per component.
    let mut colour = SceneStatistics::new();
    colour.add_picture(&[900, 0], &[0, 700], &[100, 300]);
    assert_eq!(colour.max, [900, 700, 300]);
    assert_eq!(colour.sum, 900 + 700);
    assert!(SceneStatistics::new().payload().is_none());
}

/// The generated message, written into a real stream, is read back by
/// FFmpeg's own ST 2094-40 parser with every field where it was put.
#[test]
fn ffmpeg_parses_a_generated_message_field_for_field() {
    testfixtures::require_ffmpeg();
    let payload = encode(
        [91_000, 52_000, 33_000],
        1_234,
        [11, 0, 255, 222, 333, 444, 555, 666, 99_999],
    );
    assert!(fmp4::is_st2094_40(&payload));
    let (init, mut fragments) = {
        let mut reader = FragmentReader::new();
        reader.push(&testfixtures::pipe("open-gop"));
        let mut init = None;
        let mut fragments = Vec::new();
        while let Some(unit) = reader.next_unit().expect("pipe parses") {
            match unit {
                Unit::Init(parsed) => init = Some(parsed),
                Unit::Fragment(fragment) => fragments.push(fragment),
                Unit::Trailer => {}
            }
        }
        (init.expect("init"), fragments)
    };
    let shared: Arc<[u8]> = Arc::from(payload);
    let mut bytes = init.bytes.clone();
    for fragment in &mut fragments {
        fmp4::write_st2094_40_fragment(fragment, &init, |_| Ok(Some(Arc::clone(&shared))))
            .expect("writes");
        bytes.extend_from_slice(&fragment.bytes);
    }
    let path =
        testfixtures::fixture_dir().join(format!("hdr10plus-generated-{}.mp4", std::process::id()));
    std::fs::write(&path, bytes).expect("fixture");
    let probe = testfixtures::run(
        std::process::Command::new(testfixtures::ffprobe())
            .args(["-v", "error", "-select_streams", "v:0", "-show_frames"])
            .args([
                "-read_intervals",
                "%+#1",
                "-show_entries",
                "frame_side_data",
            ])
            .args(["-of", "default=noprint_wrappers=1"])
            .arg(&path),
    );
    std::fs::remove_file(&path).ok();
    // Flat `key=value` lines keep repeated keys in order (JSON keeps the last).
    let text = String::from_utf8_lossy(&probe);
    let values = |key: &str| -> Vec<String> {
        text.lines()
            .filter_map(|line| line.split_once('='))
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| v.to_owned())
            .collect()
    };
    assert_eq!(values("application version"), ["1"], "{text}");
    assert_eq!(values("num_windows"), ["1"]);
    assert_eq!(values("targeted_system_display_maximum_luminance"), ["0/1"]);
    assert_eq!(
        values("maxscl"),
        ["91000/100000", "52000/100000", "33000/100000"]
    );
    assert_eq!(values("average_maxrgb"), ["1234/100000"]);
    assert_eq!(values("num_distribution_maxrgb_percentiles"), ["9"]);
    assert_eq!(
        values("distribution_maxrgb_percentage"),
        PERCENTAGES.iter().map(u8::to_string).collect::<Vec<_>>()
    );
    assert_eq!(
        values("distribution_maxrgb_percentile"),
        ["11", "0", "255", "222", "333", "444", "555", "666", "99999"]
            .map(|v| format!("{v}/100000"))
    );
    assert_eq!(values("fraction_bright_pixels"), ["0/1000"]);
}

#[test]
fn shots_follow_refresh_flags_pooled_to_a_minimum_length() {
    let mark = |level1: u16, refresh| {
        Some(ShotMark {
            level1: Some((0, level1, level1 / 2)),
            refresh,
        })
    };
    // Flags every 30 pictures mark the cuts; a short 10-picture shot pools
    // into the one before it.
    let mut marks: Vec<_> = (0..100).map(|i| mark(1000, i % 30 == 0 && i > 0)).collect();
    marks[95] = mark(1000, true);
    assert_eq!(shot_starts(&marks), [0, 30, 60]);
    // A flag on every picture is not marking cuts: Level 1 changes do.
    let mut every: Vec<_> = (0..90)
        .map(|i| mark(if i < 40 { 1000 } else { 2000 }, true))
        .collect();
    every[3] = None;
    assert_eq!(shot_starts(&every), [0, 40]);
    // A flag on the first picture alone is not marking cuts either.
    let only_first: Vec<_> = (0..120)
        .map(|i| mark(1000 + (i / 30) as u16 * 100, i == 0))
        .collect();
    assert_eq!(shot_starts(&only_first), [0, 30, 60, 90]);
    // No flags at all: Level 1 changes cut the shots.
    let no_flags: Vec<_> = (0..90)
        .map(|i| mark(if i < 45 { 700 } else { 900 }, false))
        .collect();
    assert_eq!(shot_starts(&no_flags), [0, 45]);
    // A short final shot joins the one before it; a lone shot stands.
    assert_eq!(shot_starts(&[mark(1, false); 10]), [0]);
    assert!(shot_starts(&[]).is_empty());
}

#[test]
fn a_real_rpu_yields_its_shot_mark() {
    let mark = rpu_shot_mark(&testfixtures::p7_rpu()).expect("the fixture RPU parses");
    if let Some((min, max, avg)) = mark.level1 {
        assert!(min <= avg && avg <= max && max <= 4095);
    }
    assert!(rpu_shot_mark(&[0x7C, 0x01, 0xFF]).is_none());
}
