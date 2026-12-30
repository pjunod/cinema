//! The first window on the real copy engine, for the titles the
//! shared-start qualifier must tell apart. Each test generates its own
//! source with ffmpeg and runs the head census and the primary generation
//! as a rehearsal: the same children, mux, normalizer and HEVC tap a
//! shared start runs, over the loopback Input bridge with the test byte
//! budget. No store, session or range exists here.
use super::*;
use crate::copyrange::run_source_census;
use plurx_core::domain::AudioStream;
use plurx_core::fmp4::InBandParameterSets;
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
    let cache = crate::test_tempdir().expect("runtime cache");
    let stop = CancellationToken::new();
    let recipe = recipe(video);
    let Head {
        census,
        contract,
        memory,
        input,
        _primary_file,
    } = head(file, &recipe, cache.path(), &stop).await?;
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

fn recipe(video: CopyVideoOptions) -> CopyRecipe {
    CopyRecipe {
        video,
        audio_index: None,
        transcode_audio: false,
        audio_delivery: None,
    }
}

/// What a primary generation starts from: the head census, the
/// normalization contract, the copy's memory and its Input.
struct Head {
    census: CopyClockCensus,
    contract: Arc<CopyNormalizationContract>,
    memory: Arc<crate::admission::CopyMemoryPermit>,
    input: SourceInput,
    /// Open until every child has joined.
    _primary_file: std::fs::File,
}

async fn head(
    file: &MediaFile,
    recipe: &CopyRecipe,
    runtime_cache: &Path,
    stop: &CancellationToken,
) -> Result<Head, String> {
    let video = recipe.video;
    let bytes = std::fs::read(&file.path).expect("bounded fixture bytes");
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
        runtime_cache,
        None,
        stop,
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
    Ok(Head {
        census,
        contract,
        memory,
        input,
        _primary_file,
    })
}

/// The whole copy from `start_seconds`, through the same child and mux as
/// [`rehearse`], as the fragmented MP4 it publishes. A rehearsal drops its
/// media, so what a viewer is served is read here.
async fn publish(
    file: &MediaFile,
    video: CopyVideoOptions,
    start_seconds: f64,
    hdr10plus: Arc<plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>,
) -> Result<Vec<u8>, String> {
    let (served, _) = copied(file, video, start_seconds, |mux| {
        mux.with_hdr10plus(hdr10plus)
    })
    .await?;
    Ok([served.init, served.segments.concat()].concat())
}

/// What the copy `owner` makes of the mux serves, and for each segment
/// whether its rows were kept from Analysis.
async fn copied(
    file: &MediaFile,
    video: CopyVideoOptions,
    start_seconds: f64,
    owner: impl FnOnce(ObservedCopyMux) -> ObservedCopyMux,
) -> Result<(Served, Vec<bool>), String> {
    let cache = crate::test_tempdir().expect("runtime cache");
    let recipe = recipe(video);
    let head = head(file, &recipe, cache.path(), &CancellationToken::new()).await?;
    let mut mux = owner(ObservedCopyMux::new(
        head.contract,
        head.census.first_dts,
        0,
        recipe.tracks(file),
        video,
        plurx_core::transcode::copy_inspects_hevc(file),
        head.memory,
    )?);
    let mut running = spawn_source_generation(
        head.input,
        &file.path,
        &recipe.args(file, start_seconds)?,
        cache.path(),
        CopyGenerationOwner::Rehearsal,
        Arc::new(ProducerSlot::new()),
    )
    .await?;
    let served = tokio::time::timeout(Duration::from_secs(180), async {
        let mut served = Served {
            init: Vec::new(),
            segments: Vec::new(),
        };
        let mut kept = Vec::new();
        let mut take = |events: Vec<CopyMuxEvent>| {
            for event in events {
                match event {
                    CopyMuxEvent::Init { av, .. } => served.init.extend(&av.bytes),
                    CopyMuxEvent::Origin { .. } => {}
                    CopyMuxEvent::Segment(output) => {
                        kept.push(output.bare_keyframes);
                        served.segments.push(output.segment.media.bytes);
                    }
                }
            }
        };
        loop {
            let pipes = running
                .pipes
                .as_mut()
                .ok_or("copy_output_readers_missing")?;
            let event = pipes.next().await.ok_or("copy_output_readers_lost")?;
            let eof = pipes.all_eof();
            take(mux.feed(event)?);
            if eof {
                break;
            }
        }
        take(mux.finish()?.0);
        Ok::<_, String>((served, kept))
    })
    .await
    .map_err(|_| "the copy did not finish".to_owned())
    .and_then(|served| served);
    running.settle(served.is_ok()).await?;
    served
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
        // A seventh of a second is no whole number of the copied track's
        // 1/16000 ticks, so no picture's time can be read in it.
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

/// A Matroska title's scan counts the source's 1/1000 while its packet clock
/// is written in the MP4 track's 1/16000: every such film with a usable scan
/// was refused as `hdr10plus_scan_time_base` (2026-12-22). Its copy starts,
/// and each published picture carries the message of the shot its own source
/// time falls in, from the title's start and from a resume. The resume lands
/// on an open-GOP keyframe, whose leading pictures FFmpeg gives equal decode
/// times that the MP4 muxer then raises off the millisecond.
#[tokio::test]
async fn a_matroska_copy_carries_each_pictures_generated_hdr10plus() {
    use plurx_core::fmp4::{self, FragmentReader, Unit};
    use plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration;
    use plurx_core::testfixtures;
    use plurx_core::transcode::hdr10plus_scan::{GeneratedShot, HDR10PLUS_GENERATION_VERSION};

    testfixtures::require_ffmpeg();
    let fixture = crate::test_tempdir().expect("fixture directory");
    let path = fixture.path().join("generated.mkv");
    encode(
        &path,
        12,
        &[
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            "keyint=48:min-keyint=48:open-gop=1:bframes=4:b-adapt=0:b-pyramid=1:scenecut=0:pools=1:frame-threads=1:log-level=none",
        ],
    );
    let probe = String::from_utf8(testfixtures::run(
        std::process::Command::new(testfixtures::ffprobe())
            .args(["-v", "error", "-of", "json", "-show_streams"])
            .args(["-select_streams", "v:0", "-show_entries", "packet=pts"])
            .arg(&path),
    ))
    .expect("probe text");
    let document: serde_json::Value = serde_json::from_str(&probe).expect("probe");
    assert_eq!(document["streams"][0]["time_base"], "1/1000");
    // Every picture's source time, in the order the copy carries them.
    let pictures: Vec<i64> = document["packets"]
        .as_array()
        .expect("packets")
        .iter()
        .map(|packet| packet["pts"].as_i64().expect("pts"))
        .collect();
    let mut shown = pictures.clone();
    shown.sort_unstable();
    // As the scan writes them: shots tile the title and each begins exactly
    // on a picture's time, here on every keyframe and halfway between two.
    let shots: Vec<GeneratedShot> = (0..shown.len())
        .step_by(24)
        .map(|first| GeneratedShot {
            first_pts: shown[first],
            end_pts: shown.get(first + 24).copied().unwrap_or(i64::MAX),
            payload: testfixtures::st2094_40(first as u32 + 1),
        })
        .collect();
    let file = media_file(path, "hevc", "Main", 12_000);
    let video = CopyVideoOptions::from_probe(&file, Some(&probe), false, false)
        .with_hdr10plus_generated(Some([3; 32]));
    assert_eq!(video.packet_clock_timescale(), Some(16_000));
    let generation = Arc::new(Hdr10PlusGeneration::succeeded(
        file.id,
        file.size,
        file.mtime,
        HDR10PLUS_GENERATION_VERSION,
        (1, 1000),
        shots,
    ));
    let mut raised = 0;
    for start_seconds in [0.0, 5.0] {
        rehearse(
            &file,
            video,
            start_seconds,
            3_000,
            Some(Arc::clone(&generation)),
        )
        .await
        .expect("the start reaches its window");
        let published = publish(&file, video, start_seconds, Arc::clone(&generation))
            .await
            .expect("the copy completes");
        let mut reader = FragmentReader::new();
        reader.push(&published);
        let (mut init, mut messages) = (None, Vec::new());
        while let Some(unit) = reader.next_unit().expect("published media parses") {
            match unit {
                Unit::Init(value) => init = Some(value),
                Unit::Fragment(fragment) => {
                    let video = init.as_ref().and_then(|init| init.video()).expect("video");
                    // The copy ends in an audio-only fragment.
                    let Some(track) = fragment.track(video.id) else {
                        continue;
                    };
                    let mut decode = track.base_decode_time;
                    for (sample, bytes) in fragment.samples_with_bytes(video.id) {
                        let message = fmp4::sample_st2094_40(
                            bytes.expect("sample bytes"),
                            video.nal_length_size,
                        )
                        .expect("sample parses")
                        .expect("every picture carries a message");
                        messages.push(message);
                        raised += usize::from((decode as i64 + sample.cto) % 16 != 0);
                        decode += u64::from(sample.duration);
                    }
                }
                Unit::Trailer => {}
            }
        }
        // The copy ran to the title's end, so its pictures are the last ones.
        let landed = pictures.len() - messages.len();
        assert_eq!(landed == 0, start_seconds == 0.0, "landed at {landed}");
        for (pts, message) in pictures[landed..].iter().zip(&messages) {
            let shot = generation
                .shots
                .iter()
                .position(|shot| (shot.first_pts..shot.end_pts).contains(pts))
                .expect("shots tile the title");
            assert_eq!(
                message, &generation.shots[shot].payload,
                "from {start_seconds} s, the picture at {pts} ms is in shot {shot}"
            );
        }
        let carried: std::collections::BTreeSet<_> = messages.iter().collect();
        assert!(carried.len() > 4, "the copy crosses several cuts");
    }
    assert!(raised > 0, "a raised presentation time was exercised");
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
        reader: 0,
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

fn ffmpeg_output<A: AsRef<std::ffi::OsStr>>(args: impl IntoIterator<Item = A>) -> Vec<u8> {
    plurx_core::testfixtures::run(
        std::process::Command::new(plurx_core::testfixtures::ffmpeg()).args(args),
    )
}

/// One hash for each picture of `path`, in presentation order.
fn pictures(path: &Path) -> Vec<String> {
    let path = path.to_str().expect("a UTF-8 path");
    let listed = ffmpeg_output([
        "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-f", "framemd5", "-",
    ]);
    String::from_utf8(listed)
        .expect("framemd5 is text")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.rsplit(',').next().expect("a hash").trim().to_owned())
        .collect()
}

/// The production pipe a copy of `file` from `start` reads.
fn copy_pipe(file: &MediaFile, video: CopyVideoOptions, start: f64) -> Vec<u8> {
    ffmpeg_output(plurx_core::transcode::copy_pipe_args_with_dolby_vision(
        file,
        start,
        None,
        true,
        plurx_core::transcode::Pacing::unpaced(),
        video,
    ))
}

/// What a copy served: its init and its segments, in order.
struct Served {
    init: Vec<u8>,
    segments: Vec<Vec<u8>>,
}

impl Served {
    /// The pictures of these segments, decoded together from the init.
    fn pictures(&self, segments: impl IntoIterator<Item = usize>) -> Vec<String> {
        let dir = crate::test_tempdir().expect("decode directory");
        let path = dir.path().join("served.mp4");
        let mut bytes = self.init.clone();
        for at in segments {
            bytes.extend_from_slice(&self.segments[at]);
        }
        std::fs::write(&path, bytes).expect("served bytes");
        pictures(&path)
    }

    /// What the served samples say about their parameter sets, repeats merged.
    fn in_band(&self) -> Vec<InBandParameterSets> {
        use plurx_core::fmp4::{FragmentReader, Unit};
        let mut reader = FragmentReader::new();
        reader.push(&self.init);
        self.segments.iter().for_each(|bytes| reader.push(bytes));
        let Some(Unit::Init(init)) = reader.next_unit().expect("init") else {
            panic!("the init comes first");
        };
        let mut found = Vec::new();
        while let Some(unit) = reader.next_unit().expect("served units") {
            if let Unit::Fragment(fragment) = unit {
                found.push(
                    plurx_core::fmp4::sampled_parameter_sets(&init, &fragment)
                        .expect("readable samples")
                        .against_entry,
                );
            }
        }
        found.dedup();
        found
    }

    /// The video samples of one segment, as served.
    fn video_samples(&self, segment: usize) -> Vec<Vec<u8>> {
        use plurx_core::fmp4::{FragmentReader, Unit};
        let mut reader = FragmentReader::new();
        reader.push(&self.init);
        reader.push(&self.segments[segment]);
        let Some(Unit::Init(init)) = reader.next_unit().expect("init") else {
            panic!("the init comes first");
        };
        let video = init.video().expect("video");
        assert_eq!(video.nal_length_size, 4);
        let mut samples = Vec::new();
        while let Some(unit) = reader.next_unit().expect("served units") {
            if let Unit::Fragment(fragment) = unit {
                samples.extend(
                    fragment
                        .samples_with_bytes(video.id)
                        .into_iter()
                        .map(|(_, sample)| sample.expect("a whole sample").to_vec()),
                );
            }
        }
        samples
    }

    /// The pictures of segment `to`, decoded after segment `from` by a decoder
    /// that is not given the init again: a seek back in a playing title. Raw
    /// units, because an MP4 reader puts fragments in time order.
    fn seeked_back(&self, from: usize, to: usize) -> Vec<String> {
        let dir = crate::test_tempdir().expect("decode directory");
        let playing = dir.path().join("playing.mp4");
        std::fs::write(&playing, [&self.init[..], &self.segments[from]].concat())
            .expect("served bytes");
        // The filter writes the init's sets first; the sample's own follow.
        let mut units = ffmpeg_output([
            "-nostdin",
            "-v",
            "error",
            "-i",
            playing.to_str().expect("a UTF-8 path"),
            "-map",
            "0:v:0",
            "-c",
            "copy",
            "-bsf:v",
            "hevc_mp4toannexb",
            "-f",
            "hevc",
            "-",
        ]);
        for sample in self.video_samples(to) {
            let mut rest = &sample[..];
            while let Some((length, tail)) = rest.split_first_chunk::<4>() {
                let (unit, tail) = tail.split_at(u32::from_be_bytes(*length) as usize);
                units.extend_from_slice(&[0, 0, 0, 1]);
                units.extend_from_slice(unit);
                rest = tail;
            }
        }
        let path = dir.path().join("back.hevc");
        std::fs::write(&path, units).expect("raw units");
        let shown = pictures(&path);
        shown[self.pictures([from]).len()..].to_vec()
    }

    /// Every segment decoded alone, as after a seek to it.
    fn entered(&self) -> Vec<Vec<String>> {
        (0..self.segments.len())
            .map(|at| self.pictures([at]))
            .collect()
    }
}

const ROLL_LIMITS: plurx_core::copy_segmenter::Limits = plurx_core::copy_segmenter::Limits {
    floor_seconds: 3,
    first_floor_seconds: 1,
    max_bytes: 48_000_000,
    max_seconds: 15,
    target_seconds: 16,
    publish_gate_secs: 0,
};

/// A whole rolling copy of `file` from `start`. The options are the caller's,
/// so a test can say whether a census preceded the start.
async fn roll(file: &MediaFile, video: CopyVideoOptions, start: f64) -> Served {
    let feed = copy_pipe(file, video, start);
    let session = crate::test_tempdir().expect("session directory");
    let outcome = crate::copyseg::run_from(
        &feed[..],
        session.path().to_path_buf(),
        "entries",
        ROLL_LIMITS,
        file,
        video,
        start == 0.0,
    )
    .await;
    assert!(
        matches!(outcome, plurx_core::copy_segmenter::Outcome::Completed(_)),
        "from {start} s: {outcome:?}"
    );
    let playlist = std::fs::read_to_string(session.path().join("index.m3u8")).expect("playlist");
    Served {
        init: std::fs::read(session.path().join("init.mp4")).expect("init"),
        segments: playlist
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|name| std::fs::read(session.path().join(name)).expect("segment"))
            .collect(),
    }
}

/// The options a rolling copy uses for a title no census has measured.
fn unmeasured(file: &MediaFile) -> CopyVideoOptions {
    let video = plurxd_media::copyseg::rolling_copy_video_options(file, None, false, false, false);
    assert!(video.retains_hevc_parameter_sets());
    assert!(!video.hevc_parameter_sets_vary());
    video
}

async fn indexed(file: &MediaFile, video: CopyVideoOptions) -> plurx_core::segplan::FragmentIndex {
    let cache = crate::test_tempdir().expect("runtime cache");
    let built = crate::fragindex::build(file, video, cache.path(), Duration::from_secs(120)).await;
    let crate::fragindex::IndexOutcome::Built(index) = built else {
        panic!("the title indexes: {built:?}");
    };
    assert!(index.parameter_sets_constant, "presentable as VOD");
    *index
}

#[derive(Default)]
struct Segments(std::sync::Mutex<Vec<(u32, Vec<u8>)>>);

impl crate::vodgen::Sink for Segments {
    async fn materialize(&self, entry: u32, bytes: Vec<u8>) -> std::io::Result<()> {
        self.0.lock().expect("segments").push((entry, bytes));
        Ok(())
    }
}

/// A VOD generation of the indexed title from plan entry `entry` to its end.
/// Answers the entry's start in seconds with what was served.
async fn generate(
    file: &MediaFile,
    video: CopyVideoOptions,
    index: &plurx_core::segplan::FragmentIndex,
    entry: usize,
) -> (f64, Served) {
    use plurx_core::fmp4::{FragmentReader, Unit};
    let policy = plurx_core::fmp4::CutPolicy::new(3, 1, 48_000_000, 15, index.timescale);
    let duration = file.duration_ms.expect("a duration");
    let plan = plurx_core::segplan::plan_copy(
        index,
        &policy,
        &plurx_core::segplan::TrackDurations {
            video_ms: duration,
            audio_ms: duration,
            audio_bits_per_second: 256_000,
        },
    );
    let start = plan.entries[entry].start_ticks as f64 / f64::from(index.timescale);
    let feed = copy_pipe(file, video, start);
    let mut reader = FragmentReader::new();
    reader.push(&feed);
    let Some(Unit::Init(mut muxer)) = reader.next_unit().expect("init") else {
        panic!("the pipe opens with its init");
    };
    crate::vodgen::sanitize_stale_dolby_brand(&mut muxer);
    let identity = crate::renditiondir::InitIdentity::establish(&muxer, index.promotion.clone())
        .expect("the init identity");
    let init = identity.served_init_for(&muxer).expect("the served init");
    let sink = Segments::default();
    let outcome = crate::vodgen::run(
        &feed[..],
        crate::vodgen::Generation {
            parser_input_bytes: crate::vodgen::copy_parser_input_bytes(&plan),
            plan,
            index: Some(index.clone()),
            landing_clock: None,
            encoded_audio_anchor: None,
            source_audio: None,
            copied_audio: None,
            encoded_frame_ticks: None,
            encoded_video_origin: None,
            identity,
            convert_dolby_vision: false,
            dv_refit: None,
            hdr10plus_copy: None,
            retain_hevc_parameter_sets: video.retains_hevc_parameter_sets(),
            start_entry: entry as u32,
            policy,
            hdr10plus: None,
        },
        &sink,
        "entries",
    )
    .await;
    assert!(
        matches!(
            outcome,
            crate::vodgen::Outcome::Ran {
                produced_through: Some(_)
            }
        ),
        "from entry {entry}: {outcome:?}"
    );
    let written = sink.0.into_inner().expect("segments");
    assert_eq!(written[0].0 as usize, entry);
    let served = Served {
        init: init.bytes,
        segments: written.into_iter().map(|(_, bytes)| bytes).collect(),
    };
    (start, served)
}

/// Keyframes without sets on both sides of a redefinition: the first part is
/// coded with the record's PPS, the third with the second part's.
pub(in crate::copyrange) fn title_with_bare_keyframes(
) -> (tempfile::TempDir, MediaFile, CopyVideoOptions) {
    let head = format!("{FIRST_PPS}:repeat-headers=0");
    let tail = format!("{SECOND_PPS}:repeat-headers=0");
    varying_title(&[&head, SECOND_PPS, &tail])
}

/// A seek into the third part used to decode every frame with the first PPS
/// (0 of 96 frames matched the source, 2026-12-22).
#[tokio::test]
async fn a_vod_copy_plays_through_and_seeks_where_keyframes_lack_the_sets_in_force() {
    let (_fixture, file, video) = title_with_bare_keyframes();
    let source = pictures(&file.path);
    assert_eq!(source.len(), 36 * 24);
    let index = indexed(&file, video).await;
    let (_, whole) = generate(&file, video, &index, 0).await;
    let last = whole.segments.len() - 1;
    assert!(last >= 6, "segments in every part");
    assert_eq!(whole.pictures(0..=last), source, "played through");
    assert_eq!(whole.entered().concat(), source, "entered at each segment");
    // Back from the last part into the first: the decoder still holds the
    // second PPS.
    let opening = whole.pictures([0]);
    assert!(source.starts_with(&opening));
    assert_eq!(whole.seeked_back(last, 0), opening);

    // A generation the seek itself starts serves the same video.
    for entry in [last, last - 1, last / 2, 1] {
        let (start, seeked) = generate(&file, video, &index, entry).await;
        assert_eq!(seeked.segments.len(), whole.segments.len() - entry);
        for at in 0..seeked.segments.len() {
            assert!(
                seeked.video_samples(at) == whole.video_samples(entry + at),
                "segment {at} from {start} s"
            );
        }
        // Counted, not timed: each joined part's sound outlasts its pictures,
        // so film time runs ahead of the picture count.
        let before = whole.pictures(0..entry).len();
        assert_eq!(seeked.pictures(0..seeked.segments.len()), source[before..]);
    }
}

#[tokio::test]
async fn a_rolling_copy_plays_through_and_seeks_where_keyframes_lack_the_sets_in_force() {
    let (_fixture, file, video) = title_with_bare_keyframes();
    let source = pictures(&file.path);
    for options in [video, unmeasured(&file)] {
        let whole = roll(&file, options, 0.0).await;
        let last = whole.segments.len() - 1;
        assert!(last >= 6, "segments in every part");
        assert_eq!(whole.pictures(0..=last), source, "played through");
        assert_eq!(whole.entered().concat(), source, "entered at each segment");
        if options.hevc_parameter_sets_vary() {
            // The census told the copy before the stream did.
            assert_eq!(whole.seeked_back(last, 0), whole.pictures([0]));
        }
    }
    // A start inside the second part sees that part's sets, and serves the
    // third part with them.
    let resumed = roll(&file, video, 14.0).await;
    let entered = resumed.entered().concat();
    assert_eq!(entered, source[source.len() - entered.len()..]);
    assert!(entered.len() >= 22 * 24);
}

/// A copy that starts past the last redefinition never sees the sets in force,
/// and nothing it reads says so. It is served unchanged, not refused.
#[tokio::test]
async fn a_rolling_copy_from_past_the_last_redefinition_is_served_as_it_was_read() {
    let (_fixture, file, video) = title_with_bare_keyframes();
    let served = roll(&file, video, 26.0).await;
    assert!(served.pictures(0..served.segments.len()).len() >= 10 * 24);
    assert_eq!(served.in_band(), [InBandParameterSets::Absent]);
}

/// A local viewer's range took the rolling copy's place and its options, which
/// keep the sets of every HEVC title, but refused the first keyframe that
/// lacked them: part-way through a film, with nothing left to serve
/// (2026-12-30). It serves what the rolling copy serves. A shared range of the
/// same title still refuses it.
#[tokio::test]
async fn a_local_range_plays_through_and_seeks_where_keyframes_lack_the_sets_in_force() {
    let (_fixture, file, video) = title_with_bare_keyframes();
    let source = pictures(&file.path);
    for options in [video, unmeasured(&file)] {
        let (whole, kept) = copied(&file, options, 0.0, |mux| mux.for_local_viewer(true))
            .await
            .expect("a local range plays through");
        let last = whole.segments.len() - 1;
        assert!(last >= 6, "segments in every part");
        assert_eq!(whole.pictures(0..=last), source, "played through");
        assert_eq!(whole.entered().concat(), source, "entered at each segment");
        assert!(kept.iter().all(|kept| *kept), "no index from these rows");
        if options.hevc_parameter_sets_vary() {
            assert_eq!(whole.seeked_back(last, 0), whole.pictures([0]));
        }
    }
    let (resumed, _) = copied(&file, video, 14.0, |mux| mux.for_local_viewer(false))
        .await
        .expect("a resume inside the second part");
    let entered = resumed.entered().concat();
    assert_eq!(entered, source[source.len() - entered.len()..]);
    assert!(entered.len() >= 22 * 24);
    // Past the last redefinition the sets in force are unknown: served as
    // read, as the rolling copy serves it.
    let (late, _) = copied(&file, video, 26.0, |mux| mux.for_local_viewer(false))
        .await
        .expect("a start past the last redefinition");
    assert!(late.pictures(0..late.segments.len()).len() >= 10 * 24);
    assert_eq!(late.in_band(), [InBandParameterSets::Absent]);

    let refused = copied(&file, video, 0.0, |mux| mux)
        .await
        .err()
        .expect("a shared range refuses the keyframe");
    assert_eq!(refused, "hevc_configuration_unsupported");
}

/// A title whose keyframes carry their own sets is copied as it was, and its
/// rows still build an index.
#[tokio::test]
async fn a_local_range_writes_no_sets_into_a_title_whose_keyframes_carry_them() {
    let (_fixture, file, video) = varying_title(&[FIRST_PPS, SECOND_PPS]);
    let (local, kept) = copied(&file, video, 0.0, |mux| mux.for_local_viewer(true))
        .await
        .expect("a local range");
    let (shared, _) = copied(&file, video, 0.0, |mux| mux)
        .await
        .expect("a shared range");
    assert!(local.init == shared.init && local.segments == shared.segments);
    assert!(kept.iter().all(|kept| !kept));
}

/// Titles that play today keep their bytes: one whose keyframes all carry
/// their own sets, and one that never repeats a set because it never changes
/// one, which is most of a library.
#[tokio::test]
async fn vod_and_rolling_copies_write_no_sets_into_titles_that_play_today() {
    let (_fixture, file, video) = varying_title(&[FIRST_PPS, SECOND_PPS]);
    let index = indexed(&file, video).await;
    assert!(index.promotion.entry_sets.is_empty());

    let plain = format!("{FIRST_PPS}:repeat-headers=0");
    let (_fixture, file, _) = varying_title(&[&plain]);
    let source = pictures(&file.path);
    let served = roll(&file, unmeasured(&file), 0.0).await;
    assert_eq!(served.pictures(0..served.segments.len()), source);
    assert_eq!(served.in_band(), [InBandParameterSets::Absent]);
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
