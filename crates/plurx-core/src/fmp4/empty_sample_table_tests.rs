use std::io::Write;
use std::process::{Command, Stdio};

use super::*;
use crate::fmp4::{FragmentReader, PromotionInputs, Unit};
use crate::testfixtures;
use crate::vod_generation::identity::{InitIdentity, InitRefused};

const SECONDS: usize = 8;

fn film(path: &std::path::Path) {
    testfixtures::require_ffmpeg();
    testfixtures::run(
        Command::new(testfixtures::ffmpeg())
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc=s=128x72:r=24:d={SECONDS}"))
            .args(["-c:v", "libx264", "-g", "24", "-keyint_min", "24"])
            .args(["-sc_threshold", "0", "-bf", "0"])
            .arg(path),
    );
}

/// The object render's mux: the film's picture copied from `start`, beside
/// 7.1.4 PCM that arrives on a pipe.
fn object_render_init(film: &std::path::Path, start: &str) -> Init {
    let mut child = Command::new(testfixtures::ffmpeg())
        .args(["-v", "error", "-ss", start, "-noaccurate_seek", "-i"])
        .arg(film)
        .args(["-f", "s24le", "-sample_rate", "48000"])
        .args(["-ch_layout", "7.1.4", "-i", "pipe:0"])
        .args(["-map", "0:v:0", "-map", "1:a:0"])
        .args(["-c:v", "copy", "-c:a", "pcm_s24le"])
        // The production copy pipe's timeline options (`copy_pipe_args`).
        .args(["-avoid_negative_ts", "make_zero", "-use_editlist", "0"])
        .arg("-movflags")
        .arg("+frag_keyframe+empty_moov+delay_moov+default_base_moof")
        .args(["-f", "mp4", "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the mux");
    let mut sound = child.stdin.take().expect("mux input");
    let writer = std::thread::spawn(move || {
        let second = vec![0; 48_000 * 12 * 3];
        for _ in 0..SECONDS {
            sound.write_all(&second)?;
        }
        std::io::Result::Ok(())
    });
    let output = child.wait_with_output().expect("mux output");
    assert!(output.status.success());
    writer.join().expect("sound writer").expect("write sound");
    let mut reader = FragmentReader::new();
    reader.push(&output.stdout);
    match reader.next_unit().expect("readable mux") {
        Some(Unit::Init(init)) => init,
        other => panic!("expected the init first, got {other:?}"),
    }
}

/// Where the last track's `stts` payload starts: the PCM track's.
fn sound_times(init: &Init) -> usize {
    let at = init.bytes.windows(4).rposition(|kind| kind == b"stts");
    at.expect("a sound sample time table") + 4
}

#[test]
fn object_render_generations_share_one_init_wherever_they_start() {
    let folder = tempfile::tempdir().expect("folder");
    let path = folder.path().join("film.mp4");
    film(&path);
    let inits = ["0", "1.5", "4.2"].map(|start| object_render_init(&path, start));
    assert!(
        inits.iter().any(|init| init.bytes != inits[0].bytes),
        "FFmpeg no longer writes a start-dependent init; this test proves nothing"
    );
    let identity = InitIdentity::establish(&inits[0], PromotionInputs::default()).expect("first");
    let served = inits.map(|init| identity.served_init_for(&init).expect("same rendition"));
    for later in &served {
        assert_eq!(later.bytes, served[0].bytes);
    }

    // What is served still parses as the same two tracks.
    let mut reader = FragmentReader::new();
    reader.push(&served[0].bytes);
    reader.push(&[0, 0, 0, 8, b'f', b'r', b'e', b'e']);
    match reader.next_unit().expect("readable init") {
        Some(Unit::Init(init)) => assert_eq!(init.tracks, served[0].tracks),
        other => panic!("expected an init, got {other:?}"),
    }
}

#[test]
fn only_the_unused_time_is_cleared_and_other_drift_is_still_refused() {
    let folder = tempfile::tempdir().expect("folder");
    let path = folder.path().join("film.mp4");
    film(&path);
    let init = object_render_init(&path, "0");
    let times = sound_times(&init);
    assert_eq!(be_u32(&init.bytes, times + 4), 1);

    let mut cleared = init.clone();
    clear_unused_sample_times(&mut cleared).expect("clear");
    assert_eq!(cleared.bytes.len(), init.bytes.len() - 8);
    assert_eq!(cleared.bytes[times..times + 8], [0; 8]);
    assert_eq!(cleared.bytes[times + 8..], init.bytes[times + 16..]);
    let once = cleared.bytes.clone();
    clear_unused_sample_times(&mut cleared).expect("clear again");
    assert_eq!(cleared.bytes, once);

    let identity = InitIdentity::establish(&init, PromotionInputs::default()).expect("first");
    let mut drifted = init.clone();
    let entry = drifted.bytes.windows(4).position(|kind| kind == b"ipcm");
    let channels = entry.expect("PCM sample entry") + 4 + 16;
    assert_eq!(drifted.bytes[channels..channels + 2], [0, 12]);
    drifted.bytes[channels + 1] = 6;
    assert!(matches!(
        identity.served_init_for(&drifted),
        Err(InitRefused::MuxerDrift { .. })
    ));
}

#[test]
fn a_table_that_describes_samples_is_left_alone() {
    let folder = tempfile::tempdir().expect("folder");
    let path = folder.path().join("film.mp4");
    film(&path);
    let init = object_render_init(&path, "0");
    let changed = |kind: &[u8; 4], offset: usize, value: u8| {
        let mut init = init.clone();
        let at = init.bytes.windows(4).rposition(|found| found == kind);
        init.bytes[at.expect("box") + offset] = value;
        let before = init.bytes.clone();
        clear_unused_sample_times(&mut init).expect("clear");
        init.bytes == before
    };
    // A sample size count, and a file with no `mvex`, which is progressive.
    assert!(changed(b"stsz", 4 + 11, 1));
    assert!(changed(b"mvex", 0, b'x'));
}
