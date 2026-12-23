//! The first window on the real copy engine, for the titles the
//! shared-start qualifier must tell apart. Each test generates its own
//! source with ffmpeg and runs the head census and the primary generation
//! as a rehearsal: the same children, mux, normalizer and HEVC tap a
//! shared start runs, over the loopback Input bridge with the test byte
//! budget. No store, session or range exists here.
use super::*;
use crate::copyrange::run_source_census;
use plurx_core::domain::AudioStream;
use plurx_core::transcode::CopyVideoOptions;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn media_file(path: PathBuf, codec: &str, profile: &str, duration_ms: i64) -> MediaFile {
    let metadata = std::fs::metadata(&path).expect("fixture metadata");
    MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 1,
        item_id: 1,
        path,
        size: metadata.len() as i64,
        mtime: metadata
            .modified()
            .expect("fixture mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("unix mtime")
            .as_secs() as i64,
        duration_ms: Some(duration_ms),
        container: Some("mkv".into()),
        video_codec: Some(codec.into()),
        video_codec_tag: None,
        field_order: None,
        video_profile: Some(profile.into()),
        width: Some(640),
        height: Some(360),
        bit_depth: Some(8),
        hdr: None,
        hdr_format: None,
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        hdr10plus_authored: None,
        bitrate: Some(1_000_000),
        audio_streams: vec![AudioStream {
            index: 0,
            codec: "aac".into(),
            channels: Some(2),
            sample_rate: Some(48_000),
            ..Default::default()
        }],
        subtitle_streams: Vec::new(),
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: Default::default(),
    }
}

fn encode(path: &Path, seconds: u32, video: &[&str]) {
    let mut command = std::process::Command::new(plurx_core::testfixtures::ffmpeg());
    command
        .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=size=640x360:rate=24:duration={seconds}"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!(
            "sine=frequency=440:sample_rate=48000:duration={seconds}"
        ))
        .args(["-map", "0:v:0", "-map", "1:a:0"])
        .args(video)
        .args([
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-threads:a",
            "1",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-shortest",
            "-f",
            "matroska",
        ])
        .arg(path);
    plurx_core::testfixtures::run(&mut command);
}

/// One rehearsed start of `file` at the requested position: the head census, the
/// normalization contract and the primary generation up to `forward_ms`.
async fn rehearse(
    file: &MediaFile,
    video: CopyVideoOptions,
    start_seconds: f64,
    forward_ms: u64,
    hdr10plus: Option<Arc<plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>>,
) -> Result<StartWindow, String> {
    let bytes = std::fs::read(&file.path).expect("bounded fixture bytes");
    let cache = crate::test_tempdir().expect("runtime cache");
    let stop = CancellationToken::new();
    let recipe = CopyRecipe {
        video,
        audio_index: None,
        transcode_audio: false,
        audio_delivery: None,
    };
    let object_version = crate::fragment_index_cluster::inspect_source(file)
        .await
        .expect("fixture object version");
    // The held fixture files stay open until every child has joined.
    let (head_input, _head_file) = SourceInput::qualification_fixture(&bytes).await;
    let census = run_source_census(
        head_input,
        object_version,
        file,
        video,
        CopyGenerationOwner::Rehearsal,
        Arc::new(ProducerSlot::new()),
        cache.path(),
        None,
        &stop,
    )
    .await
    .map_err(|error| format!("head census: {error}"))?;
    let contract = Arc::new(
        CopyNormalizationContract::from_head(
            file,
            video,
            &census.raw_canonical_init,
            &census.raw_canonical_fragment,
        )
        .map_err(|error| format!("contract: {error}"))?,
    );
    let memory = Arc::new(
        crate::admission::CopyMemoryPool::new(1 << 30)
            .acquire(
                crate::copyrange::admission_charge(
                    file.size,
                    file.duration_ms,
                    recipe.tracks(file).audio_bits_per_second,
                ),
                crate::admission::CopyPriority::Background,
                tokio::time::Instant::now() + Duration::from_secs(60),
            )
            .await
            .map_err(|_| "copy memory".to_owned())?,
    );
    let (input, _primary_file) = SourceInput::qualification_fixture(&bytes).await;
    rehearse_start_window(
        StartWindowRehearsal {
            file,
            recipe: &recipe,
            contract,
            census: &census,
            hdr10plus,
            memory,
            start_seconds,
            forward_ms,
            runtime_cache: cache.path(),
            stop: &stop,
            deadline: Instant::now() + Duration::from_secs(180),
        },
        input,
    )
    .await
}

/// Countdown (shared-library file 1421, 2026-11-28): an SDR H.264 title is the one that
/// played. Its rehearsed start reaches the hls.js forward window, and the
/// window is real media measured from the request.
#[tokio::test]
async fn an_sdr_title_reaches_its_first_window() {
    plurx_core::testfixtures::require_ffmpeg();
    let fixture = crate::test_tempdir().expect("fixture directory");
    let path = fixture.path().join("sdr.mkv");
    encode(
        &path,
        30,
        &[
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-profile:v",
            "high",
            "-g",
            "48",
            "-keyint_min",
            "48",
            "-sc_threshold",
            "0",
            "-bf",
            "0",
        ],
    );
    let file = media_file(path, "h264", "High", 30_000);
    let window = rehearse(
        &file,
        CopyVideoOptions::new(false, false),
        0.0,
        16_000,
        None,
    )
    .await
    .expect("an SDR start reaches its window");
    assert!(window.segments > 0);
    assert!(
        window.media_origin_ms as f64 + window.produced_ms as f64 >= 16_000.0,
        "the window leads the request by the forward window: {window:?}"
    );
    assert!(!window.complete, "a 30 s title is not finished at 16 s");

    // A resume after several keyframes must start from its verified landing.
    let resume = rehearse(
        &file,
        CopyVideoOptions::new(false, false),
        8.0,
        16_000,
        None,
    )
    .await
    .expect("the same SDR title reaches its window from a resume");
    assert!(
        (6_000..=8_500).contains(&resume.media_origin_ms),
        "the range starts near the resume: {resume:?}"
    );
    assert!(
        resume.media_origin_ms as f64 + resume.produced_ms as f64 >= 24_000.0,
        "the window leads the resume by the forward window: {resume:?}"
    );
    assert!(
        !resume.complete,
        "the resume window precedes EOF: {resume:?}"
    );
}

/// A generation that cannot time the first observed pair cannot certify
/// a rehearsal, even though a plain copy of the same title reaches Start.
#[tokio::test]
async fn generated_hdr10plus_timing_refusal_reaches_the_rehearsal() {
    use plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration;
    use plurx_core::testfixtures;
    use plurx_core::transcode::hdr10plus_scan::{GeneratedShot, HDR10PLUS_GENERATION_VERSION};

    testfixtures::require_ffmpeg();
    let fixture = crate::test_tempdir().expect("fixture directory");
    let path = fixture.path().join("generated.mkv");
    encode(
        &path,
        8,
        &[
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            "keyint=48:min-keyint=48:open-gop=0:bframes=0:scenecut=0:pools=1:frame-threads=1:log-level=none",
        ],
    );
    let file = media_file(path, "hevc", "Main", 8_000);
    let video = CopyVideoOptions::new(false, false);
    assert!(rehearse(&file, video, 0.0, 3_000, None).await.is_ok());
    let generation = Arc::new(Hdr10PlusGeneration {
        file_id: file.id,
        size: file.size,
        mtime: file.mtime,
        version: HDR10PLUS_GENERATION_VERSION.into(),
        digest: "03".repeat(32),
        // Deliberately differs from the Matroska packet clock.
        time_base: (1, 7),
        shots: vec![GeneratedShot {
            first_pts: 0,
            end_pts: 56,
            payload: testfixtures::st2094_40(5),
        }],
        failure: None,
    });
    let refusal = rehearse(
        &file,
        video.with_hdr10plus_generated(Some([3; 32])),
        0.0,
        3_000,
        Some(generation),
    )
    .await
    .expect_err("the copied pair proved the timing cannot be used");
    assert_eq!(refusal, "copy_hdr10plus_untimed:hdr10plus_scan_time_base");
}

/// The same title asked for more than it holds: a short title's start is
/// eligible once its copy is complete, as a viewer's start answers it.
#[tokio::test]
async fn a_title_shorter_than_the_window_starts_once_complete() {
    plurx_core::testfixtures::require_ffmpeg();
    let fixture = crate::test_tempdir().expect("fixture directory");
    let path = fixture.path().join("short.mkv");
    encode(
        &path,
        8,
        &[
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-profile:v",
            "high",
            "-g",
            "48",
            "-keyint_min",
            "48",
            "-sc_threshold",
            "0",
            "-bf",
            "0",
        ],
    );
    let file = media_file(path, "h264", "High", 8_000);
    let window = rehearse(
        &file,
        CopyVideoOptions::new(false, false),
        0.0,
        48_000,
        None,
    )
    .await
    .expect("a short title starts");
    assert!(window.complete);
    assert!(window.produced_ms < 48_000);
}

/// 12 s HEVC encodes joined into one title, and the copy recipe a `Varying`
/// census selects for it: its in-band parameter sets are kept.
fn varying_title(parts: &[&str]) -> (tempfile::TempDir, MediaFile, CopyVideoOptions) {
    plurx_core::testfixtures::require_ffmpeg();
    let fixture = crate::test_tempdir().expect("fixture directory");
    let common = "keyint=48:min-keyint=48:open-gop=0:scenecut=0:repeat-headers=1:log-level=none:pools=1:frame-threads=1";
    let mut names = String::new();
    for (at, part) in parts.iter().enumerate() {
        let params = format!("{common}:{part}");
        names.push_str(&format!("file '{at}.mkv'\n"));
        encode(
            &fixture.path().join(format!("{at}.mkv")),
            12,
            &[
                "-c:v",
                "libx265",
                "-preset",
                "ultrafast",
                "-x265-params",
                &params,
            ],
        );
    }
    let list = fixture.path().join("parts.txt");
    std::fs::write(&list, names).expect("concat list");
    let path = fixture.path().join("varying.mkv");
    let mut join = std::process::Command::new(plurx_core::testfixtures::ffmpeg());
    join.args([
        "-nostdin", "-v", "error", "-f", "concat", "-safe", "0", "-i",
    ])
    .arg(&list)
    .args(["-c", "copy", "-f", "matroska"])
    .arg(&path);
    plurx_core::testfixtures::run(&mut join);
    let file = media_file(path, "hevc", "Main", 12_000 * parts.len() as i64);
    let census = plurx_core::transcode::hevc_census::Census {
        revision: plurx_core::transcode::hevc_census::REVISION,
        verdict: plurx_core::transcode::hevc_census::Verdict::Varying,
        size: file.size,
        mtime: file.mtime,
        samples: 7,
        differing: 6,
        index_attempts: 0,
    };
    let probe = format!(
        r#"{{"{}":{}}}"#,
        plurx_core::transcode::hevc_census::PROBE_KEY,
        census.to_json()
    );
    let video = CopyVideoOptions::from_probe(&file, Some(&probe), false, false);
    assert!(
        video.retains_hevc_parameter_sets(),
        "a Varying census keeps the in-band parameter sets"
    );
    (fixture, file, video)
}

const FIRST_PPS: &str = "bframes=0:ref=1:cbqpoffs=-6:crqpoffs=-6";
const SECOND_PPS: &str = "bframes=0:ref=1:cbqpoffs=-1:crqpoffs=-2";

/// The film A Family Affair (shared-library file 7018): its PPS changes under
/// one id at chunk boundaries and every keyframe carries its own. Its census
/// recorded `Varying` and chose a copy that keeps those sets, which decodes;
/// the copy's own inspection refused the change all the same, as
/// `hevc_configuration_unsupported`, for every client (2026-12-21).
#[tokio::test]
async fn a_title_that_redefines_its_pps_starts_when_its_copy_keeps_the_sets() {
    let (_fixture, file, video) = varying_title(&[FIRST_PPS, SECOND_PPS]);
    // The change is 12 s in; the hls.js window needs 16 s.
    let window = rehearse(&file, video, 0.0, 16_000, None)
        .await
        .expect("a kept redefinition starts");
    assert!(window.produced_ms >= 16_000);
    // A seek past the change starts on the second definition.
    rehearse(&file, video, 14.0, 4_000, None)
        .await
        .expect("a seek past the redefinition starts");
    // The recipe that deletes the sets would decode the rest against the
    // first definition: still refused.
    let refused = rehearse(
        &file,
        CopyVideoOptions::from_probe(&file, None, false, false),
        0.0,
        16_000,
        None,
    )
    .await
    .expect_err("a deleted redefinition refuses the start");
    assert_eq!(refused, "hevc_configuration_unsupported");
}

/// The third part is coded with the second PPS and carries none, so a player
/// that seeks into it holds the first. The source tap cannot show it: its
/// filter writes the record's PPS into those keyframes.
#[tokio::test]
async fn a_kept_redefinition_is_refused_where_a_keyframe_is_served_without_its_pps() {
    let bare = format!("{SECOND_PPS}:repeat-headers=0");
    let (_fixture, file, video) = varying_title(&[FIRST_PPS, SECOND_PPS, &bare]);
    for (start, forward_ms) in [(0.0, 28_000), (26.0, 4_000)] {
        let refused = rehearse(&file, video, start, forward_ms, None)
            .await
            .expect_err("a keyframe without its PPS refuses the copy");
        assert_eq!(refused, "hevc_configuration_unsupported", "from {start} s");
    }
}

/// The bytes a rolling copy of `file` from `start` reads from ffmpeg, cut by
/// the segmenter a session runs. The options are the caller's, so a test can
/// say whether a census preceded the start.
async fn roll(
    file: &MediaFile,
    video: CopyVideoOptions,
    start: f64,
) -> plurx_core::copy_segmenter::Outcome {
    let args = plurx_core::transcode::copy_pipe_args_with_dolby_vision(
        file,
        start,
        None,
        true,
        plurx_core::transcode::Pacing::unpaced(),
        video,
    );
    let mut copy = std::process::Command::new(plurx_core::testfixtures::ffmpeg());
    let feed = plurx_core::testfixtures::run(copy.args(&args));
    let session = crate::test_tempdir().expect("session directory");
    crate::copyseg::run(
        &feed[..],
        session.path().to_path_buf(),
        "entries",
        plurx_core::copy_segmenter::Limits {
            floor_seconds: 3,
            first_floor_seconds: 1,
            max_bytes: 48_000_000,
            max_seconds: 15,
            target_seconds: 16,
            publish_gate_secs: 0,
        },
        file,
        video,
        None,
    )
    .await
}

/// The options a rolling copy uses for a title no census has measured.
fn unmeasured(file: &MediaFile) -> CopyVideoOptions {
    let video = plurxd_media::copyseg::rolling_copy_video_options(file, None, false, false, false);
    assert!(video.retains_hevc_parameter_sets());
    assert!(!video.hevc_parameter_sets_vary());
    video
}

/// The VOD index and the rolling copy of the title above. Both kept the
/// changing sets and served the bare keyframes, where a seek decoded every
/// frame with the first PPS (0 of 96 frames matched the source, 2026-12-22).
#[tokio::test]
async fn vod_and_rolling_copies_refuse_a_keyframe_served_without_its_pps() {
    use plurx_core::copy_segmenter::Outcome;
    use plurx_core::hevc_configuration::ENTRY_WITHOUT_PPS;
    let bare = format!("{SECOND_PPS}:repeat-headers=0");
    let (_fixture, file, video) = varying_title(&[FIRST_PPS, SECOND_PPS, &bare]);
    let cache = crate::test_tempdir().expect("runtime cache");
    let built = crate::fragindex::build(&file, video, cache.path(), Duration::from_secs(120)).await;
    let crate::fragindex::IndexOutcome::Built(index) = built else {
        panic!("the title indexes: {built:?}");
    };
    assert!(!index.parameter_sets_constant, "not presentable as VOD");
    let proof = index.promotion.hevc_configuration.as_ref().expect("proof");
    assert!(proof.refuses_entry_without_pps(), "{proof:?}");
    assert!(proof.slices > 0, "the pass's own proof carries the refusal");

    // From the head, with and without a census; and from a seek into the bare
    // part, where only the census can say that the sets change.
    for (options, start) in [(video, 0.0), (unmeasured(&file), 0.0), (video, 26.0)] {
        let outcome = roll(&file, options, start).await;
        assert!(
            matches!(&outcome, Outcome::InvalidHevcConfiguration(reason) if reason == ENTRY_WITHOUT_PPS),
            "from {start} s: {outcome:?}"
        );
    }
}

/// The rule is about a title whose sets change. One whose keyframes each
/// carry their own PPS is served, and so is one that never repeats a set
/// because it never changes one, which is most of a library.
#[tokio::test]
async fn vod_and_rolling_copies_keep_titles_a_seek_can_enter() {
    use plurx_core::copy_segmenter::Outcome;
    let (_fixture, file, video) = varying_title(&[FIRST_PPS, SECOND_PPS]);
    let cache = crate::test_tempdir().expect("runtime cache");
    let built = crate::fragindex::build(&file, video, cache.path(), Duration::from_secs(120)).await;
    let crate::fragindex::IndexOutcome::Built(index) = built else {
        panic!("the title indexes: {built:?}");
    };
    assert!(index.parameter_sets_constant, "{:?}", index.promotion);
    let proof = index.promotion.hevc_configuration.as_ref().expect("proof");
    assert!(!proof.refuses_entry_without_pps(), "{proof:?}");
    for options in [video, unmeasured(&file)] {
        let outcome = roll(&file, options, 0.0).await;
        assert!(matches!(outcome, Outcome::Completed(_)), "{outcome:?}");
    }

    let plain = format!("{FIRST_PPS}:repeat-headers=0");
    let (_fixture, file, _) = varying_title(&[&plain]);
    let outcome = roll(&file, unmeasured(&file), 0.0).await;
    assert!(matches!(outcome, Outcome::Completed(_)), "{outcome:?}");
}

/// A new SPS is a different stream from the one the init promised, whatever
/// the copy keeps.
#[tokio::test]
async fn a_title_whose_sps_changes_is_refused_hevc_configuration_unsupported() {
    let (_fixture, file, video) = varying_title(&["bframes=0:ref=1", "bframes=3:ref=4"]);
    // The change is 12 s in; the hls.js window needs 16 s.
    let refused = rehearse(&file, video, 0.0, 16_000, None)
        .await
        .expect_err("a configuration change refuses the start");
    assert_eq!(refused, "hevc_configuration_unsupported");
}

/// A film whose first picture comes after `seconds` of uncompressed audio, at
/// about 6 MB a second: every byte before it has to be read, whichever ffmpeg
/// opens the file.
fn late_picture(fixture: &Path, seconds: f64) -> MediaFile {
    let path = fixture.join("late.mkv");
    let mut command = std::process::Command::new(plurx_core::testfixtures::ffmpeg());
    command
        .args(["-nostdin", "-v", "error", "-y", "-itsoffset"])
        .arg(seconds.to_string())
        .args(["-f", "lavfi", "-i", "testsrc2=s=320x180:r=24:d=2"])
        .args(["-f", "lavfi", "-i"])
        .arg(format!("anullsrc=r=192000:cl=7.1:d={seconds}"))
        .args(["-map", "0:v", "-map", "1:a", "-c:v", "libx264"])
        .args(["-preset", "ultrafast", "-g", "24", "-c:a", "pcm_s32le"])
        .args(["-f", "matroska"])
        .arg(&path);
    plurx_core::testfixtures::run(&mut command);
    media_file(path, "h264", "Constrained Baseline", 8_500)
}

async fn head_census(file: &MediaFile) -> Result<(), String> {
    let bytes = std::fs::read(&file.path).expect("bounded fixture bytes");
    let cache = crate::test_tempdir().expect("runtime cache");
    let object_version = crate::fragment_index_cluster::inspect_source(file)
        .await
        .expect("fixture object version");
    let (input, _held) = SourceInput::qualification_fixture(&bytes).await;
    run_source_census(
        input,
        object_version,
        file,
        CopyVideoOptions::new(false, false),
        CopyGenerationOwner::Rehearsal,
        Arc::new(ProducerSlot::new()),
        cache.path(),
        None,
        &CancellationToken::new(),
    )
    .await
    .map(|_| ())
}

/// A census that spends its read ceiling used to say
/// `copy_head_missing_fragment`: ffmpeg takes the refused read for the end of
/// the file and exits 0 with no packet, so the start blamed the file. The film
/// A Family Affair answered that on 11 of 20 starts (2026-12-21).
#[tokio::test]
async fn a_spent_head_ceiling_is_named_and_a_late_picture_fits_it() {
    plurx_core::testfixtures::require_ffmpeg();
    let fixture = crate::test_tempdir().expect("fixture directory");
    // 9 MB to the first picture, inside the 16 MiB ceiling; then 21 MB, past it.
    let near = late_picture(fixture.path(), 1.5);
    assert!(near.size > 8 << 20, "{} bytes", near.size);
    head_census(&near).await.expect("a late picture is found");
    let far = late_picture(fixture.path(), 3.5);
    assert!(far.size > 20 << 20, "{} bytes", far.size);
    assert_eq!(
        head_census(&far).await.expect_err("past the ceiling"),
        "copy_head_source_ceiling"
    );
}
