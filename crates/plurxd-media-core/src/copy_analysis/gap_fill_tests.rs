//! Gap filling end to end on the real copy engine. Every observation here
//! is an Analysis-owned generation run through `copyrange::fill_copy_gap`:
//! its head census child and its primary triple-output child, the observed
//! mux, normalizer, companion verifier, producer slot and reap, against a
//! generated HEVC fixture title. Its fresh private audio-lead encoder adds
//! one joined child; three fills, the contract census and timestamp witness
//! make nine fixture/observation ffmpeg children, plus one joined ffprobe.
//! The private directory survives all reads and producer settlements.
//!
//! What is not real:
//! - The physical phase is an exact, well-formed `AnalysisPhysicalPhase`
//!   value that no store admitted, and each Input is the loopback bridge over
//!   the fixture's bytes with the test byte budget. The store's phase
//!   admission and byte service have their own store tests.
//! - The head's rows come from a retired Analysis generation. The fixture
//!   feeds those measured rows through a rendered Local checkpoint to
//!   exercise the observer's binding and the merge with the real gap fill.
//!   The Local actor's checkpoint publication has its own engine fixture.
use super::*;
use crate::copy_normalization::CopyNormalizationContract;
use crate::copyrange::{
    fill_copy_gap, run_source_census, spawn_source_generation, CopyClockCensus, CopyGapFill,
    CopyGenerationOwner, CopyPipeEvent, CopyPipeKind,
};
use crate::prodrun::ProducerSlot;
use crate::source_input::SourceInput;
use plurx_core::domain::{AudioStream, MediaFile};
use plurx_core::fmp4::{FragmentReader, TrackKind, Unit};
use plurx_core::segplan::ranges::RangeGap;
use plurx_core::store::analysis_coordination::AnalysisCoordinationClaim;
use plurx_core::store::background_jobs_resources::BackgroundSourceCustodyToken;
use plurx_core::transcode::CopyVideoOptions;
use std::sync::Mutex;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const NODE: &str = "origin-node";
const NAMESPACE: &str = "catalogue";

fn media_file(path: PathBuf, duration_ms: i64) -> MediaFile {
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
        video_codec: Some("hevc".into()),
        video_codec_tag: None,
        field_order: None,
        video_profile: Some("Main".into()),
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
        // The private Matroska fixture independently encodes stereo AAC;
        // its selected video has an explicitly authored positive delay.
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

#[derive(Debug)]
struct FixtureTiming {
    video: (i128, i128),
    audio: (i128, i128),
    format_start: (i128, i128),
    duration_ms: i64,
}

fn fixture_decimal_seconds(value: &str) -> (i128, i128) {
    let sign = if value.starts_with('-') { -1 } else { 1 };
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    let (seconds, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    assert!(fraction.len() <= 9, "bounded fixture timestamp: {value}");
    let denominator = 10_i128.pow(fraction.len() as u32);
    let seconds = seconds.parse::<i128>().expect("fixture seconds");
    let fraction = if fraction.is_empty() {
        0
    } else {
        fraction
            .parse::<i128>()
            .expect("fixture fractional seconds")
    };
    (sign * (seconds * denominator + fraction), denominator)
}

/// A fresh, versioned source whose timing belongs to this regression. This
/// joined Matroska writer does not reuse any generic fixture or production
/// MP4 timestamp policy. Passthrough preserves the 288 authored video frames.
fn source_with_explicit_audio_lead(directory: &std::path::Path) -> (PathBuf, FixtureTiming) {
    const MAX_PROBE_JSON: u64 = 256 * 1024;
    let path = directory.join("explicit-audio-lead-v1.mkv");
    let mut command = std::process::Command::new(plurx_core::testfixtures::ffmpeg());
    command
        .args([
            "-nostdin", "-v", "error", "-copyts", "-itsoffset", "0.250", "-f", "lavfi", "-i",
            "testsrc2=size=640x360:rate=24:duration=12", "-f", "lavfi", "-i",
            "sine=frequency=440:sample_rate=48000:duration=12.5", "-map", "0:v:0", "-map", "1:a:0",
            "-c:v", "libx265", "-preset", "ultrafast", "-x265-params",
            "keyint=42:min-keyint=42:open-gop=1:bframes=0:scenecut=0:repeat-headers=1:log-level=none:pools=1:frame-threads=1",
            "-fps_mode:v", "passthrough", "-pix_fmt", "yuv420p", "-c:a", "aac", "-threads:a", "1", "-ac", "2", "-ar",
            "48000", "-avoid_negative_ts", "make_non_negative", "-shortest", "-f", "matroska",
        ])
        .arg(&path);
    plurx_core::testfixtures::run(&mut command);

    // Write bounded-selection metadata to disk, then enforce a byte bound
    // before loading JSON. The helper waits for the actual probe to exit.
    let probe_path = directory.join("explicit-audio-lead-v1.ffprobe.json");
    let mut probe = std::process::Command::new(plurx_core::testfixtures::ffprobe());
    probe
        .args([
            "-v", "error", "-read_intervals", "%+13", "-show_packets", "-show_streams", "-show_format",
            "-show_entries",
            "packet=stream_index,pts,duration:stream=index,codec_type,codec_name,time_base,channels,sample_rate:format=start_time,duration",
            "-of", "json",
        ])
        .arg(&path)
        .stdout(std::fs::File::create(&probe_path).expect("private fixture probe output"));
    plurx_core::testfixtures::run(&mut probe);
    let json_bytes = std::fs::metadata(&probe_path)
        .expect("fixture probe size")
        .len();
    assert!(
        json_bytes <= MAX_PROBE_JSON,
        "fixture probe JSON bound: {json_bytes}"
    );
    let document: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&probe_path).expect("bounded fixture probe JSON"))
            .expect("fixture probe JSON");
    let streams = document["streams"].as_array().expect("fixture streams");
    assert_eq!(streams.len(), 2, "only authored video and audio");
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video")
        .expect("fixture video");
    let audio = streams
        .iter()
        .find(|s| s["codec_type"] == "audio")
        .expect("fixture audio");
    let packets = document["packets"].as_array().expect("fixture packets");
    let timestamps = |stream: &serde_json::Value| {
        packets
            .iter()
            .filter(|p| p["stream_index"] == stream["index"])
            .map(|p| p["pts"].as_i64().expect("integer fixture PTS"))
            .collect::<Vec<_>>()
    };
    let video_pts = timestamps(video);
    let audio_pts = timestamps(audio);
    let packet_time = |pts: i64, stream: &serde_json::Value| {
        let (numerator, denominator) = stream["time_base"]
            .as_str()
            .expect("fixture time base")
            .split_once('/')
            .expect("rational fixture time base");
        let numerator = numerator.parse::<i128>().expect("time base numerator");
        let denominator = denominator.parse::<i128>().expect("time base denominator");
        assert!(
            numerator > 0 && denominator > 0,
            "positive fixture time base"
        );
        (i128::from(pts) * numerator, denominator)
    };
    let duration_text = document["format"]["duration"]
        .as_str()
        .expect("fixture duration");
    let duration = fixture_decimal_seconds(duration_text);
    assert!(
        duration.0 * 4 >= 49 * duration.1 && duration.0 <= 13 * duration.1,
        "full authored 12 s video plus lead fits the bounded probe interval: duration={duration:?}"
    );
    let timing = FixtureTiming {
        video: packet_time(*video_pts.first().expect("first video packet"), video),
        audio: packet_time(*audio_pts.first().expect("first audio packet"), audio),
        format_start: fixture_decimal_seconds(
            document["format"]["start_time"]
                .as_str()
                .expect("fixture format start"),
        ),
        duration_ms: i64::try_from((duration.0 * 1000 + duration.1 / 2) / duration.1)
            .expect("bounded fixture duration in milliseconds"),
    };
    eprintln!("explicit-audio-lead-v1: ffmpeg={} ffprobe={} video_pts={} tb={} audio_pts={} tb={} format_start={} duration={} video_packets={} audio_packets={} authored_video_delay=250/1000s",
        plurx_core::testfixtures::ffmpeg(), plurx_core::testfixtures::ffprobe(), video_pts[0], video["time_base"],
        audio_pts[0], audio["time_base"], document["format"]["start_time"], duration_text, video_pts.len(), audio_pts.len());
    assert_eq!(video["codec_name"], "hevc");
    assert_eq!(audio["codec_name"], "aac");
    assert_eq!(audio["channels"], 2);
    assert_eq!(audio["sample_rate"], "48000");
    assert_eq!(
        video_pts.len(),
        288,
        "all authored video packets survive the private source writer"
    );
    assert!(
        video_pts.windows(2).all(|p| p[0] < p[1]),
        "strict authored video PTS order"
    );
    // Container origin and signed packet clocks are separate: one observed
    // source had video 250 ms, audio -21 ms and format 0. Keep the measured
    // audio PTS for the packet-offset oracle, not a container-start proxy.
    assert_eq!(
        timing.format_start.0, 0,
        "the private container has the authored zero origin: {timing:?}"
    );
    assert_eq!(
        4 * (timing.video.0 * timing.format_start.1 - timing.format_start.0 * timing.video.1),
        timing.video.1 * timing.format_start.1,
        "video starts exactly 250 ms after the container origin: {timing:?}"
    );
    let lead_num = timing.video.0 * timing.audio.1 - timing.audio.0 * timing.video.1;
    let lead_den = timing.video.1 * timing.audio.1;
    assert!(
        lead_num * 4 >= lead_den,
        "authored audio lead is at least 250 ms: {timing:?}"
    );
    (path, timing)
}

/// A fresh loopback Input of the fixture's exact bytes for each child, as a
/// phase's `open` yields. The held files stay alive until the test ends.
fn opener(
    bytes: &Arc<Vec<u8>>,
    held: &Arc<Mutex<Vec<std::fs::File>>>,
) -> impl FnMut() -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<SourceInput, String>>>>
{
    let bytes = Arc::clone(bytes);
    let held = Arc::clone(held);
    move || {
        let bytes = Arc::clone(&bytes);
        let held = Arc::clone(&held);
        Box::pin(async move {
            let (input, file) = SourceInput::qualification_fixture(&bytes).await;
            held.lock().expect("held fixture files").push(file);
            Ok(input)
        })
    }
}

/// An Analysis generation retired early (the head) and the separately filled
/// gap it leaves merge into one complete set whose rows are exactly a single
/// whole-title Analysis observation's.
#[tokio::test]
async fn an_analysis_filled_head_and_gap_merge_into_the_whole_title_analysis_observation() {
    plurx_core::testfixtures::require_ffmpeg();
    let stop = CancellationToken::new();
    let run = head_and_gap_equal_the_whole_title(stop.clone());
    tokio::pin!(run);
    match tokio::time::timeout(Duration::from_secs(240), &mut run).await {
        Ok(result) => result.expect("the copy generations"),
        Err(_) => {
            // The stop token is every generation's loss token: the running
            // fill retires its child and joins its pipe tasks, Input and
            // reap before it returns, so no ffmpeg outlives the test.
            stop.cancel();
            let settled = run.await;
            panic!("the copy generations did not finish in 240 s; cancelled, they settled with {settled:?}");
        }
    }
}

fn failed(step: &'static str) -> impl Fn(crate::copyrange::CopyGapFillError) -> String {
    move |error| format!("{step}: {error:?}")
}

/// Observe the actual same-recipe mux outputs before range verification.
/// Equal sample durations alone would miss independently rebased track starts.
async fn assert_clocked_head_preserves_samples_and_audio_offset(
    fill: &CopyGapFill<'_>,
    census: &CopyClockCensus,
    fixture: &FixtureTiming,
    input: SourceInput,
) -> Result<(), String> {
    let args = fill.recipe.args(fill.file, 0.0)?;
    let mut running = spawn_source_generation(
        input,
        &fill.file.path,
        &args,
        fill.runtime_cache,
        CopyGenerationOwner::Analysis { phase: fill.phase },
        Arc::new(ProducerSlot::new()),
    )
    .await?;
    let observed = async {
        let mut av_reader = FragmentReader::new();
        let mut canonical_reader = FragmentReader::new();
        let (mut av_init, mut av_fragment, mut canonical_init, mut canonical_fragment) =
            (None, None, None, None);
        loop {
            let pipes = running.pipes.as_mut().ok_or("fixture output readers")?;
            let event = tokio::select! {
                ()=fill.stop.cancelled()=>return Err("fixture timestamp witness cancelled".to_owned()),
                event=pipes.next()=>event.ok_or("fixture timestamp witness lost output")?,
            };
            match event {
                CopyPipeEvent::Data(kind, bytes) => {
                    let (reader, init, fragment) = match kind {
                        CopyPipeKind::Av => (&mut av_reader, &mut av_init, &mut av_fragment),
                        CopyPipeKind::Canonical => (
                            &mut canonical_reader,
                            &mut canonical_init,
                            &mut canonical_fragment,
                        ),
                        _ => continue,
                    };
                    reader.push(&bytes);
                    while let Some(unit) = reader.next_unit().map_err(|error| error.to_string())? {
                        match unit {
                            Unit::Init(value) if init.is_none() => *init = Some(value),
                            Unit::Fragment(value) if fragment.is_none() => *fragment = Some(value),
                            _ => {}
                        }
                    }
                }
                CopyPipeEvent::Failed(_, error) => return Err(error),
                CopyPipeEvent::Eof(_) if pipes.all_eof() => {
                    return Err("fixture timestamp witness ended without a pair".into());
                }
                _ => {}
            }
            if av_init.is_some()
                && av_fragment.is_some()
                && canonical_init.is_some()
                && canonical_fragment.is_some()
            {
                break;
            }
        }
        Ok((
            av_init.ok_or("observed AV init")?,
            av_fragment.ok_or("observed AV fragment")?,
            canonical_init.ok_or("observed canonical init")?,
            canonical_fragment.ok_or("observed canonical fragment")?,
        ))
    }
    .await;
    // This witness claims only its first physical pair. Retire and join the
    // actual producer, every writer and SourceInput on both success and error.
    let settled = running.settle(false).await;
    let (av_init, av, canonical_init, canonical) = observed?;
    settled?;
    let canonical_video = canonical_init.video().ok_or("fixture canonical video")?;
    let av_video = av_init.video().ok_or("fixture AV video")?;
    let audio = av_init
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Audio)
        .ok_or("fixture AV audio")?;
    let canonical_track = canonical
        .track(canonical_video.id)
        .ok_or("canonical track")?;
    let video_track = av.track(av_video.id).ok_or("AV video track")?;
    let audio_track = av.track(audio.id).ok_or("AV audio track")?;
    assert_eq!(canonical_video.timescale, av_video.timescale);
    let tuples = |track: &plurx_core::fmp4::TrackFragment| {
        track
            .samples()
            .map(|sample| (sample.duration, sample.size, sample.flags, sample.cto))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        tuples(canonical_track),
        tuples(video_track),
        "audio must not stretch a video sample"
    );
    let canonical_payloads = canonical.samples_with_bytes(canonical_video.id);
    let av_payloads = av.samples_with_bytes(av_video.id);
    assert_eq!(
        canonical_payloads
            .iter()
            .map(|(_, bytes)| bytes)
            .collect::<Vec<_>>(),
        av_payloads
            .iter()
            .map(|(_, bytes)| bytes)
            .collect::<Vec<_>>(),
        "the timestamp policy preserves every copied video payload"
    );
    let video_first = video_track.samples().next().ok_or("first video sample")?;
    let audio_first = audio_track.samples().next().ok_or("first audio sample")?;
    let video_pts = i128::from(video_track.base_decode_time) + i128::from(video_first.cto);
    let audio_pts = i128::from(audio_track.base_decode_time) + i128::from(audio_first.cto);
    // Bind the production census to independently observed source packets,
    // then compare the mux against actual source audio/video, not priming defaults.
    let format = census.format_start.ok_or("fixture format start")?;
    let census_video = (
        i128::from(census.first_pts) * i128::from(census.first_dts.time_base_num),
        i128::from(census.first_dts.time_base_den),
    );
    assert_eq!(
        census_video.0 * fixture.video.1,
        fixture.video.0 * census_video.1,
        "census video PTS matches the private source probe: {fixture:?}"
    );
    assert_eq!(
        i128::from(format.dts) * i128::from(format.time_base_num) * fixture.format_start.1,
        fixture.format_start.0 * i128::from(format.time_base_den),
        "census format origin matches the private source probe: {fixture:?}"
    );
    let expected_num = fixture.video.0 * fixture.audio.1 - fixture.audio.0 * fixture.video.1;
    let expected_den = fixture.video.1 * fixture.audio.1;
    let actual_num =
        video_pts * i128::from(audio.timescale) - audio_pts * i128::from(av_video.timescale);
    let actual_den = i128::from(av_video.timescale) * i128::from(audio.timescale);
    let clocks = format!(
        "source probe={fixture:?}; census video PTS={}*{}/{}, format start={}*{}/{}, source lead={expected_num}/{expected_den}s; mux video PTS={video_pts}/{}, audio PTS={audio_pts}/{}, mux lead={actual_num}/{actual_den}s",
        census.first_pts,
        census.first_dts.time_base_num,
        census.first_dts.time_base_den,
        format.dts,
        format.time_base_num,
        format.time_base_den,
        av_video.timescale,
        audio.timescale,
    );
    assert!(
        expected_num > 0,
        "the authored fixture must have a positive audio lead: {clocks}"
    );
    assert_eq!(
        actual_num * expected_den,
        expected_num * actual_den,
        "the mux must preserve the source's initial A/V offset without an edit list: {clocks}"
    );
    assert!(!av_video.has_edit_list && !audio.has_edit_list);
    Ok(())
}

async fn head_and_gap_equal_the_whole_title(stop: CancellationToken) -> Result<(), String> {
    // Retain the private source through every generation's actual settlement.
    let fixture = crate::test_tempdir().expect("private audio-lead fixture");
    let (path, fixture_timing) = source_with_explicit_audio_lead(fixture.path());
    let source_bytes = std::fs::metadata(&path).expect("fixture source size").len();
    assert!(
        source_bytes <= 32 * 1024 * 1024,
        "private source memory bound: {source_bytes}"
    );
    let bytes = Arc::new(std::fs::read(&path).expect("bounded fixture bytes"));
    use sha2::Digest as _;
    eprintln!(
        "explicit-audio-lead-v1 source_bytes={source_bytes} source_sha256={:x}",
        sha2::Sha256::digest(bytes.as_slice())
    );
    let held = Arc::new(Mutex::new(Vec::new()));
    let mut file = media_file(path, fixture_timing.duration_ms);
    // The same HEVC inspection must survive the catalogue's alternate
    // codec spelling across independently observed generations.
    file.video_codec = Some("h265".into());
    let cache = crate::test_tempdir().expect("runtime cache");
    let recipe = CopyRecipe {
        video: CopyVideoOptions::new(false, false),
        audio_index: None,
        transcode_audio: false,
        audio_delivery: None,
    };
    let video_identity = crate::fragindex::identity_for(&file, recipe.video).argv_fingerprint;
    let object_version = crate::fragment_index_cluster::inspect_source(&file)
        .await
        .expect("fixture object version");
    let source = source_for_copy(NAMESPACE, &file, &video_identity, &object_version, NODE)
        .expect("copy source");
    let claim = AnalysisCoordinationClaim {
        request_id: uuid::Uuid::new_v4().to_string(),
        node_id: NODE.into(),
        fence: 1,
    };
    let phase = AnalysisPhysicalPhase {
        custody: BackgroundSourceCustodyToken {
            custody_id: uuid::Uuid::new_v4().to_string(),
            owner: claim.physical_owner(),
        },
        claim,
        source: source.clone(),
        phase_sequence: 1,
    };

    // The init contract every observation of this source must share, from the
    // same head census and normalization a range's first generation runs.
    let mut open = opener(&bytes, &held);
    let census = run_source_census(
        open().await?,
        object_version.clone(),
        &file,
        recipe.video,
        CopyGenerationOwner::Analysis { phase: &phase },
        Arc::new(ProducerSlot::new()),
        cache.path(),
        None,
        &stop,
    )
    .await
    .map_err(|error| format!("head census: {error}"))?;
    let timescale = census
        .raw_canonical_init
        .video()
        .expect("fixture video track")
        .timescale;
    let init_contract = CopyNormalizationContract::from_head(
        &file,
        recipe.video,
        &census.raw_canonical_init,
        &census.raw_canonical_fragment,
    )
    .expect("head normalization contract")
    .init_contract_sha256()
    .to_owned();
    let copy_memory = crate::admission::CopyMemoryPool::new(1 << 30);
    let fill = |gap: RangeGap| CopyGapFill {
        file: &file,
        recipe: &recipe,
        phase: &phase,
        init_contract_sha256: Some(&init_contract),
        canonical_title_start: 0,
        timescale,
        gap,
        max_rows: plurx_core::store::MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES / 28,
        runtime_cache: cache.path(),
        stop: &stop,
        yield_turn: None,
        read_through: false,
        copy_memory: &copy_memory,
    };

    let mut open = opener(&bytes, &held);
    assert_clocked_head_preserves_samples_and_audio_offset(
        &fill(RangeGap {
            start: None,
            end: None,
        }),
        &census,
        &fixture_timing,
        open().await?,
    )
    .await?;

    // One whole-title observation: the reference. It is given no contract
    // to check against, as the first generation of a source nothing has
    // observed is (a local viewer's row-less demand), and establishes the
    // same one the census did. Other work asks for the reader throughout: a
    // read that must go through to the end does not stop for it.
    let asked = CancellationToken::new();
    asked.cancel();
    let whole = fill_copy_gap(
        CopyGapFill {
            init_contract_sha256: None,
            yield_turn: Some(&asked),
            read_through: true,
            ..fill(RangeGap {
                start: None,
                end: None,
            })
        },
        opener(&bytes, &held),
    )
    .await
    .map_err(failed("whole-title generation"))?;
    assert!(whole.boundaries.begins_title && whole.boundaries.eof);
    assert!(
        whole.rows.len() >= 3,
        "the fixture has several GOPs: {}",
        whole.rows.len()
    );
    let title = CopyObservationSet::from_analysis(NAMESPACE, &source, &phase, &whole)
        .expect("the set a first generation establishes");
    assert!(title.is_complete());
    assert_eq!(title.timescale(), timescale);
    assert_eq!(title.init_contract_sha256(), init_contract);

    // A seal promotes the muxer's own init whichever observation established
    // the set, so an index pass must hand over the one a generation does.
    let ride = crate::fragindex::copy_ride_tests::pass(&file, cache.path(), true)
        .await
        .copy_ride
        .expect("the index pass observes this title");
    let unpromoted = |rows: &AnalysisCopyRows| {
        plurx_core::fmp4::copy_video_init_contract_sha256(&rows.raw_init).expect("raw contract")
    };
    assert_eq!(unpromoted(&ride.rows), unpromoted(&whole));

    // The head: an Analysis generation from the title start, retired once a
    // later row is verified, which leaves the rows a viewer who stopped
    // watching would have left.
    let head = fill_copy_gap(
        fill(RangeGap {
            start: None,
            end: Some(whole.rows[1].dts),
        }),
        opener(&bytes, &held),
    )
    .await
    .map_err(failed("head generation"))?;
    assert!(head.boundaries.begins_title && !head.boundaries.eof);
    assert!(
        head.rows.len() < whole.rows.len(),
        "the head stops before the title ends: {} of {}",
        head.rows.len(),
        whole.rows.len()
    );
    let viewer = crate::playback_viewer_demand::PlaybackViewerDemand {
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id: "local-gap-fixture".into(),
    };
    let prefix = CompletedCopyRange {
        file: Arc::new(file.clone()),
        catalog_namespace: NAMESPACE.into(),
        source: source.clone(),
        authority: CopyObservationAuthority::Local(
            LocalCopyAuthority::of(&viewer).expect("a named local viewer"),
        ),
        range_id: uuid::Uuid::new_v4(),
        range_epoch: 1,
        raw_init: Arc::clone(&head.raw_init),
        init: Arc::clone(&head.init),
        checkpoint: Arc::new(CopyRangeCheckpoint {
            manifest_path: "local-gap-fixture.json".into(),
            manifest_sha256: "a".repeat(64),
            timescale,
            source_origin: head.source_origin,
            canonical_title_start: head.canonical_title_start,
            rows: Arc::from(head.rows.clone()),
            boundaries: head.boundaries,
            first_frame_rendered: true,
            inspection: head.inspection.clone(),
            row_inspections: Arc::from(head.row_inspections.clone()),
            promotion: head.promotion.clone(),
        }),
        recipe: recipe.clone(),
    };
    let mut set = CopyObservationSet::new(&prefix).expect("the rendered Local prefix");
    assert!(!set.is_complete());
    let gap = set.first_gap().expect("the unobserved tail");
    assert_eq!(
        gap,
        RangeGap {
            start: head.rows.last().map(|row| row.dts + row.duration),
            end: None,
        }
    );

    // The gap, filled separately by a seeked Analysis generation.
    let filled = fill_copy_gap(
        CopyGapFill {
            init_contract_sha256: Some(set.init_contract_sha256()),
            timescale: set.timescale(),
            canonical_title_start: set.canonical_title_start(),
            ..fill(gap)
        },
        opener(&bytes, &held),
    )
    .await
    .map_err(failed("gap-fill generation"))?;
    assert!(filled.boundaries.eof && !filled.boundaries.begins_title);
    // Whatever the seek landed on before the gap is a row the head observed,
    // and it is the same row.
    for row in filled
        .rows
        .iter()
        .filter(|row| gap.start.is_some_and(|start| row.dts < start))
    {
        assert!(head.rows.contains(row), "overlap differs at {}", row.dts);
    }
    set.observe_analysis(&phase, &filled)
        .expect("gap rows agree with the head where they overlap");
    assert!(set.is_complete());
    assert_eq!(set.first_gap(), None);
    assert_eq!(set.rows.rows(), whole.rows.as_slice());
    assert_eq!(set.rows.rows(), title.rows.rows());
    assert_eq!(set.inspections, title.inspections);
    assert_eq!(set.init_contract_sha256(), title.init_contract_sha256());

    // Overlap equality is checked, not assumed: the whole title observed
    // again is accepted, and one differing row is refused without a change.
    set.observe_analysis(&phase, &whole)
        .expect("an identical overlapping observation");
    let mut differing = whole.rows.clone();
    differing[0].bytes += 1;
    let contradiction = AnalysisCopyRows {
        raw_init: Arc::clone(&whole.raw_init),
        init: Arc::clone(&whole.init),
        source_origin: whole.source_origin,
        canonical_title_start: whole.canonical_title_start,
        rows: differing,
        boundaries: whole.boundaries,
        inspection: whole.inspection.clone(),
        row_inspections: whole.row_inspections.clone(),
        promotion: whole.promotion.clone(),
        retains_parameter_sets: whole.retains_parameter_sets,
    };
    assert!(matches!(
        set.observe_analysis(&phase, &contradiction),
        Err(CopyObservationError::Coverage)
    ));
    assert_eq!(set.rows.rows(), whole.rows.as_slice());

    // Requested audio wants the reader while a whole-title fill of an
    // unobserved source runs. The fill holds its first segment, then ends
    // with the rows cut so far instead of keeping the reader to the end of
    // the title; a later fill of the remaining gap completes the same set.
    let turn = CancellationToken::new();
    turn.cancel();
    let yielded = fill_copy_gap(
        CopyGapFill {
            init_contract_sha256: None,
            yield_turn: Some(&turn),
            ..fill(RangeGap {
                start: None,
                end: None,
            })
        },
        opener(&bytes, &held),
    )
    .await
    .map_err(failed("yielded generation"))?;
    assert!(yielded.boundaries.begins_title && !yielded.boundaries.eof);
    assert!(
        !yielded.rows.is_empty() && yielded.rows.len() < whole.rows.len(),
        "a yield returns a non-empty prefix: {} of {}",
        yielded.rows.len(),
        whole.rows.len()
    );
    let mut resumed = CopyObservationSet::from_analysis(NAMESPACE, &source, &phase, &yielded)
        .expect("a yielded first generation establishes the set");
    assert!(!resumed.is_complete());
    let rest = resumed.first_gap().expect("the tail the yield left");
    // Where the seek to that tail cannot land, the title is read again from
    // its start. That read completes the set the yielded rows are held in.
    let mut again = CopyObservationSet::from_analysis(NAMESPACE, &source, &phase, &yielded)
        .expect("the yielded rows");
    again
        .observe_analysis(&phase, &whole)
        .expect("a read from the start agrees with the yielded prefix");
    assert!(again.is_complete());
    assert_eq!(again.rows.rows(), whole.rows.as_slice());
    let rest_rows = fill_copy_gap(
        CopyGapFill {
            init_contract_sha256: Some(resumed.init_contract_sha256()),
            timescale: resumed.timescale(),
            canonical_title_start: resumed.canonical_title_start(),
            ..fill(rest)
        },
        opener(&bytes, &held),
    )
    .await
    .map_err(failed("fill after the yield"))?;
    resumed
        .observe_analysis(&phase, &rest_rows)
        .expect("the remaining gap agrees with the yielded prefix");
    assert!(resumed.is_complete());
    assert_eq!(resumed.rows.rows(), whole.rows.as_slice());
    Ok(())
}

/// Six, twelve and eighteen seconds in, then no keyframe for eighteen more.
fn source_with_keyframes_too_far_apart(directory: &std::path::Path) -> PathBuf {
    let path = directory.join("keyframes-too-far-apart-v1.mkv");
    let mut command = std::process::Command::new(plurx_core::testfixtures::ffmpeg());
    command
        .args([
            "-nostdin", "-v", "error", "-f", "lavfi", "-i",
            "testsrc2=size=160x90:rate=24:duration=36", "-f", "lavfi", "-i",
            "sine=frequency=440:sample_rate=48000:duration=36", "-map", "0:v:0", "-map", "1:a:0",
            "-c:v", "libx265", "-preset", "ultrafast", "-force_key_frames", "0,6,12,18", "-x265-params",
            "keyint=-1:open-gop=0:bframes=0:scenecut=0:repeat-headers=1:log-level=none:pools=1:frame-threads=1",
            "-pix_fmt", "yuv420p", "-c:a", "aac", "-threads:a", "1", "-ac", "2", "-ar", "48000",
            "-f", "matroska",
        ])
        .arg(&path);
    plurx_core::testfixtures::run(&mut command);
    path
}

/// The real engine on a file whose last keyframes are eighteen seconds apart.
/// A read from the start gives the file's verdict. A seek that lands in the
/// long segment does not: only the read from the start can tell whose span it
/// is.
#[tokio::test]
async fn keyframes_too_far_apart_are_judged_from_the_start_and_not_by_a_seek() {
    use crate::copyrange::CopyGapFillError::{Unindexable, Unjudged};
    plurx_core::testfixtures::require_ffmpeg();
    let fixture = crate::test_tempdir().expect("private fixture");
    let path = source_with_keyframes_too_far_apart(fixture.path());
    let bytes = Arc::new(std::fs::read(&path).expect("fixture bytes"));
    let held = Arc::new(Mutex::new(Vec::new()));
    let file = MediaFile {
        width: Some(160),
        height: Some(90),
        ..media_file(path, 36_000)
    };
    let cache = crate::test_tempdir().expect("runtime cache");
    let recipe = CopyRecipe {
        video: CopyVideoOptions::new(false, false),
        audio_index: None,
        transcode_audio: false,
        audio_delivery: None,
    };
    let video_identity = crate::fragindex::identity_for(&file, recipe.video).argv_fingerprint;
    let object_version = crate::fragment_index_cluster::inspect_source(&file)
        .await
        .expect("fixture object version");
    let source = source_for_copy(NAMESPACE, &file, &video_identity, &object_version, NODE)
        .expect("copy source");
    let claim = AnalysisCoordinationClaim {
        request_id: uuid::Uuid::new_v4().to_string(),
        node_id: NODE.into(),
        fence: 1,
    };
    let phase = AnalysisPhysicalPhase {
        custody: BackgroundSourceCustodyToken {
            custody_id: uuid::Uuid::new_v4().to_string(),
            owner: claim.physical_owner(),
        },
        claim,
        source,
        phase_sequence: 1,
    };
    let stop = CancellationToken::new();
    let copy_memory = crate::admission::CopyMemoryPool::new(1 << 30);
    let read = |gap: RangeGap, timescale: u32| {
        fill_copy_gap(
            CopyGapFill {
                file: &file,
                recipe: &recipe,
                phase: &phase,
                init_contract_sha256: None,
                canonical_title_start: 0,
                timescale,
                gap,
                max_rows: plurx_core::store::MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES / 28,
                runtime_cache: cache.path(),
                stop: &stop,
                yield_turn: None,
                read_through: false,
                copy_memory: &copy_memory,
            },
            opener(&bytes, &held),
        )
    };
    let verdict = "copy_keyframes_too_far";
    // No seek, so the timescale of the gap is not used.
    let whole = read(
        RangeGap {
            start: None,
            end: None,
        },
        1,
    )
    .await;
    let whole = whole.map(|rows| rows.rows.len());
    assert!(
        matches!(&whole, Err(Unindexable(code)) if *code == verdict),
        "{whole:?}"
    );
    let head = read(
        RangeGap {
            start: None,
            end: Some(1),
        },
        1,
    )
    .await
    .expect("the segments before the long one");
    let timescale = head.init.video().expect("video").timescale;
    let sought = read(
        RangeGap {
            start: Some(18 * u64::from(timescale)),
            end: None,
        },
        timescale,
    )
    .await;
    let sought = sought.map(|rows| rows.rows.len());
    assert!(
        matches!(&sought, Err(Unjudged(code)) if *code == verdict),
        "{sought:?}"
    );
}
