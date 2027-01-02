use super::*;
use plurx_core::fmp4::{track_projection::CopyTrackProjection, FragmentReader, Unit};
use plurx_core::testfixtures::ffmpeg;
use std::process::{Command, Stdio};

fn opening(dts: i64, duration: u64, format_start_us: i64, start: f64) -> ObjectRenderOpening {
    let first = SourcePictureObservation {
        sequence: 0,
        dts,
        pts: dts,
        duration,
        size: 1,
        checksum: [0; 32],
        flags: 1,
        side_data_count: 0,
        time_base_num: 1,
        time_base_den: 1_000,
    };
    ObjectRenderOpening::new(
        &first,
        VodSourceClock::ReportedOrigin(format_start_us),
        start,
    )
    .expect("a picture with a clock")
}

#[test]
fn the_render_starts_on_the_first_copied_picture() {
    // A resume at 12.5 s lands on the picture decoded at 11.929 s.
    let resume = opening(11_929, 42, 0, 12.5);
    assert_eq!(resume.first_sample(false, true), 572_592);
    assert_eq!(resume.first_sample(true, true), 566_544);
    assert_eq!(resume.first_sample(false, false), -27_408);
    assert_eq!(resume.start_seconds(false), 11.929);
    assert_eq!(resume.start_seconds(true), 11.803);
    // The film's first picture decodes before its zero.
    let film = opening(-83, 42, 0, 0.0);
    assert_eq!(film.first_sample(false, false), -3_984);
    assert_eq!(film.start_seconds(false), -0.083);
    // A container whose clock starts at ten seconds.
    let late = opening(21_929, 42, 10_000_000, 12.5);
    assert_eq!(late.first_sample(false, true), 1_052_592);
    assert_eq!(late.first_sample(false, false), -27_408);
    assert_eq!(late.start_seconds(false), 11.929);
}

/// The commands a split start runs, with a stand-in for the renderer's PCM:
/// both tracks open at zero, and no PCM sample is stretched to get there.
#[cfg(unix)]
#[tokio::test]
async fn a_placed_render_opens_with_the_picture_and_is_never_stretched() {
    plurx_core::testfixtures::require_ffmpeg();
    let directory = crate::test_tempdir().expect("render opening fixture");
    let path = directory.path().join("open-gop.mkv");
    let made = Command::new(ffmpeg())
        .args(["-nostdin", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("testsrc2=s=320x180:r=24000/1001:d=10")
        .args(["-c:v", "libx265", "-x265-params"])
        .arg("log-level=none:keyint=48:min-keyint=48:open-gop=1:bframes=4:scenecut=0")
        .arg(&path)
        .status()
        .expect("run ffmpeg");
    assert!(made.success());
    let mut file = crate::transcode::media_origin::video_file(&path);
    file.video_codec = Some("hevc".into());
    let probe = r#"{"format":{"start_time":"0.000000"}}"#;
    let pcm = vec![7_u8; 48_000 * 36 * 6];

    for (start, source_clock) in [(0.0, false), (5.5, false), (5.5, true)] {
        let opening = measure(
            &file,
            start,
            Some(probe),
            std::time::Duration::from_secs(20),
        )
        .await
        .expect("opening");
        let mut args: Vec<String> = ["-nostdin", "-loglevel", "error"].map(str::to_owned).into();
        if source_clock {
            args.push("-copyts".into());
        }
        args.extend(plurx_core::transcode::copy_input_seek_args(start));
        args.extend(["-i".to_owned(), path.to_string_lossy().into_owned()]);
        args.extend(plurx_core::transcode::object_render_input_args());
        args.extend(
            "-map 0:v:0 -map 1:a:0 -c:v copy -c:a pcm_s24le -ac 12 -channel_layout:a 7.1.4 \
             -ar 48000 -frames:v 96 -avoid_negative_ts make_zero -use_editlist 0 -movflags \
             frag_keyframe+empty_moov+default_base_moof+delay_moov -f mp4 pipe:1"
                .split_whitespace()
                .map(str::to_owned),
        );
        plurx_core::transcode::place_object_render(
            &mut args,
            opening.first_sample(false, source_clock),
        )
        .expect("place the render");
        // The production descriptor belongs to the producer launcher.
        let input = format!("pipe:{}", plurx_core::transcode::OBJECT_RENDER_INPUT_FD);
        for arg in &mut args {
            if *arg == input {
                *arg = "pipe:0".into();
            }
        }
        let mut child = Command::new(ffmpeg())
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("run ffmpeg");
        let mut stdin = child.stdin.take().expect("render pipe");
        let sound = pcm.clone();
        let writer = std::thread::spawn(move || {
            use std::io::Write as _;
            let _ = stdin.write_all(&sound);
        });
        let out = child.wait_with_output().expect("mux");
        writer.join().expect("render writer");
        assert!(out.status.success());

        let mut reader = FragmentReader::new();
        reader.push(&out.stdout);
        let Some(Unit::Init(init)) = reader.next_unit().expect("init") else {
            panic!("missing init");
        };
        let projection =
            CopyTrackProjection::new_with_pcm(init.clone(), 12).expect("the render's own entry");
        assert!(CopyTrackProjection::new_with_pcm(init.clone(), 8).is_err());
        assert!(CopyTrackProjection::new_with_flac(init.clone(), 12).is_err());
        for (tag, at, what) in [
            (b"pcmC", 8, "big-endian"),
            (b"pcmC", 9, "another depth"),
            (b"chnl", 11, "a repeated speaker"),
        ] {
            let mut wrong = init.clone();
            let entry = wrong
                .bytes
                .windows(4)
                .position(|name| name == tag)
                .expect("configuration box");
            wrong.bytes[entry + at] ^= 1;
            assert!(
                CopyTrackProjection::new_with_pcm(wrong, 12).is_err(),
                "{what}"
            );
        }
        let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("fragment") else {
            panic!("missing fragment");
        };
        let sound = fragment
            .track(projection.audio_init().tracks[0].id)
            .expect("sound");
        let picture = fragment
            .track(projection.video_init().tracks[0].id)
            .expect("picture");
        assert_eq!((sound.base_decode_time, picture.base_decode_time), (0, 0));
        assert!(
            sound
                .samples()
                .all(|sample| sample.duration * 36 == sample.size),
            "{start} {source_clock}: a stretched sample claims sound it does not have"
        );
        // Nor is the picture: none lasts longer than a frame. Shorter ones are
        // FFmpeg's own: after a Matroska seek it ties the decode times of the
        // first reordered pictures, with or without a render.
        let scale = projection.video_init().tracks[0].timescale;
        assert!(
            picture
                .samples()
                .all(|sample| sample.duration <= scale * 1001 / 24000 + scale / 500),
            "{start} {source_clock}: a stretched picture"
        );
        // The first picture is shown its own reorder delay (two frames) after
        // the instant both tracks open on.
        let first = picture.samples().next().expect("a first picture");
        let shown = first.cto * 1_000 / i64::from(scale);
        assert!(
            (82..=84).contains(&shown),
            "{start} {source_clock}: {shown} ms"
        );
    }
}

#[test]
fn only_a_plain_render_output_can_be_placed() {
    use plurx_core::transcode::{object_render_input_args, place_object_render};
    let mut args = object_render_input_args();
    args.extend(["-c:a".to_owned(), "pcm_s24le".to_owned()]);
    let mut placed = args.clone();
    place_object_render(&mut placed, -3_984).expect("place");
    assert_eq!(
        placed[args.len() - 2..],
        ["-af", "asetpts=N-3984", "-c:a", "pcm_s24le"]
    );
    assert!(place_object_render(&mut placed, 0).is_err(), "placed twice");
    assert!(place_object_render(&mut vec!["-c:a".into()], 0).is_err());
}
