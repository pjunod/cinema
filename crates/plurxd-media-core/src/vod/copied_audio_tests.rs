use super::*;
use plurx_core::testfixtures;

pub(in crate::vodserve) fn truehd_file() -> MediaFile {
    truehd_file_at(testfixtures::source_with_truehd(), 12_000)
}

/// The fixture laid out as a disc remux.
pub(in crate::vodserve) fn remux_truehd_file() -> MediaFile {
    truehd_file_at(testfixtures::source_with_remux_truehd(), 40_000)
}

fn truehd_file_at(path: PathBuf, duration_ms: i64) -> MediaFile {
    let mut file = super::super::copy_preparation_fixture::media_file_at(path, duration_ms);
    file.audio_streams = vec![plurx_core::domain::AudioStream {
        index: 0,
        codec: "truehd".into(),
        channels: Some(2),
        sample_rate: Some(48_000),
        ..Default::default()
    }];
    file
}

/// The fixture whose Opus frames last 20, 60, 10 and 40 ms in turn.
pub(in crate::vodserve) fn variable_opus_file() -> MediaFile {
    opus_file(testfixtures::source_with_variable_opus())
}

fn opus_file(path: PathBuf) -> MediaFile {
    let mut file = super::super::copy_preparation_fixture::media_file_at(path, 12_000);
    file.audio_streams = vec![plurx_core::domain::AudioStream {
        index: 0,
        codec: "opus".into(),
        channels: Some(2),
        sample_rate: Some(48_000),
        ..Default::default()
    }];
    file
}

/// The fixture whose Opus starts 7 ms before its first picture.
pub(in crate::vodserve) fn leading_opus_file() -> MediaFile {
    opus_file(testfixtures::source_with_leading_opus())
}

pub(in crate::vodserve) fn truehd_copy() -> plurx_core::playback::audio::AudioDelivery {
    copy_of("truehd")
}

pub(in crate::vodserve) fn copy_of(codec: &str) -> plurx_core::playback::audio::AudioDelivery {
    plurx_core::playback::audio::AudioDelivery {
        action: plurx_core::playback::audio::AudioAction::Copy {
            codec: codec.into(),
            channels: 2,
        },
        downmix: None,
        reason: "copied".into(),
        source_index: None,
    }
}

fn recipe(
    file: MediaFile,
    audio_delivery: Option<plurx_core::playback::audio::AudioDelivery>,
) -> Recipe {
    Recipe {
        audio_excluded: false,
        dv_refit_gain: None,
        source_telemetry: false,
        retained_logical: None,
        measured_candidate: None,
        file,
        audio_index: None,
        aac: false,
        audio_delivery,
        video: CopyVideoOptions::new(false, false),
        source_object_version: None,
        cluster_cache_key: None,
        copy_index_init_contract: None,
        split_video_index_artifact: None,
        encoding: None,
    }
}

#[test]
fn only_copied_audio_beside_indexed_video_needs_evidence() {
    let file = truehd_file();
    let copied = recipe(file.clone(), Some(truehd_copy()));
    assert!(copied_audio_demand(&copied, true).is_some());
    assert!(copied_audio_demand(&copied, false).is_none());
    let mut encoded = truehd_copy();
    encoded.action = plurx_core::playback::audio::AudioAction::Encode {
        codec: "aac".into(),
        channels: 2,
        layout: None,
        bitrate_kbps: 256,
        sample_rate: 48_000,
    };
    assert!(copied_audio_demand(&recipe(file.clone(), Some(encoded)), true).is_none());
    let mut split = copied.clone();
    split.audio_excluded = true;
    assert!(copied_audio_demand(&split, true).is_none());
    // Every copied codec is admitted, each with evidence of its own.
    let mut flac = file;
    flac.audio_streams[0].codec = "flac".into();
    let flac = copied_audio_demand(&recipe(flac, Some(copy_of("flac"))), true).expect("FLAC");
    assert_ne!(
        flac.source,
        copied_audio_demand(&copied, true).expect("TrueHD").source
    );
}

#[test]
fn a_copied_audio_generation_seeks_one_video_entry_early() {
    let index = super::super::copy_preparation_fixture::retained_support::synthetic_index(12);
    let plan = plurx_core::segplan::plan_copy(
        &index,
        &CutPolicy::new(1, 1, 48_000_000, 15, index.timescale),
        &TrackDurations {
            video_ms: 12_000,
            audio_ms: 12_000,
            audio_bits_per_second: 128_000,
        },
    );
    assert_eq!(generation_seek_entry(&plan, 0, Some(0)), 0);
    assert_eq!(generation_seek_entry(&plan, 3, None), 3);
    assert_eq!(generation_seek_entry(&plan, 3, Some(0)), 2);
    // Audio read 2.5 s later than its film time: the seek reaches back a
    // whole entry before the source time of the target's first unit.
    let start = |entry: u32| plan.entry(entry).expect("entry").start_ticks;
    let needed = start(6) - 5 * u64::from(plan.timescale) / 2;
    let seek = generation_seek_entry(&plan, 6, Some(2_500));
    assert!(start(seek + 1) <= needed, "seek {seek} for entry 6");
    // Audio read earlier than its film time needs no more than the entry.
    assert_eq!(generation_seek_entry(&plan, 6, Some(-2_500)), 5);
}

#[test]
fn framehash_lines_become_records_and_a_header() {
    let file = truehd_file();
    let demand = copied_audio_demand(&recipe(file, Some(truehd_copy())), true).expect("TrueHD");
    let mut reader = FramehashReader::default();
    let hash = "07dabffd1ce769a65059e80d39568cc2257ef8ffaca11e350450c435b96011c0";
    for line in [
        "#format: frame checksums",
        "#tb 0: 1/1000",
        "#media_type 0: audio",
        "#codec_id 0: truehd",
        "#sample_rate 0: 48000",
        "#stream#, dts,        pts, duration,     size, hash",
    ] {
        assert_eq!(reader.line(line).expect("header"), None);
    }
    let packet = reader
        .line(&format!(
            "0,          5,          5,        1,      116, {hash}"
        ))
        .expect("packet")
        .expect("a unit");
    assert_eq!(
        packet,
        FramehashPacket {
            pts: 5,
            duration: 1,
            record: UnitRecord::from_hex(116, hash).expect("record"),
        }
    );
    // Side data after the hash, as Opus's skip samples, is not the unit.
    let skipped = reader
        .line(&format!("0, -7, -7, 20, 307, {hash}, S=1, 10, {hash}"))
        .expect("packet")
        .expect("a unit");
    assert_eq!((skipped.pts, skipped.duration), (-7, 20));
    let stream = reader.stream(&demand).expect("stream");
    assert_eq!(stream.time_base, (1, 1000));
    assert_eq!(stream.codec, plurx_core::fmp4::CopiedAudioCodec::TrueHd);
    reader.codec = Some("mlp".into());
    assert!(reader.stream(&demand).is_err());
    assert!(reader.line("1, 0, 0, 1, 10, 00").is_err());
}

/// The evidence pass over the fixture records every source packet, and an
/// unusable file is removed so the next create prepares it again.
#[tokio::test]
async fn prepared_evidence_round_trips_and_unusable_evidence_is_prepared_again() {
    testfixtures::require_ffmpeg();
    let runtime = crate::test_tempdir().expect("runtime");
    // Variable Opus frames keep their starts; TrueHD's fixed width does not.
    let opus = variable_opus_file();
    let demand =
        copied_audio_demand(&recipe(opus.clone(), Some(copy_of("opus"))), true).expect("Opus");
    prepare_evidence(runtime.path(), &opus, &demand, STALL_AFTER)
        .await
        .expect("prepared");
    let evidence = open_evidence(runtime.path(), &demand)
        .await
        .expect("open")
        .expect("prepared evidence");
    let reference = testfixtures::source_audio_evidence(&opus.path, demand.source);
    assert_eq!(evidence.header(), reference.header());
    assert_eq!(evidence.header().runs, 0);
    let units = evidence.header().units;
    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    evidence.read(0, units, &mut ours).expect("read");
    reference.read(0, units, &mut theirs).expect("read");
    assert_eq!(ours, theirs);

    // An older catalogue row without the rate: the pass reads it.
    let mut file = truehd_file();
    file.audio_streams[0].sample_rate = None;
    let demand =
        copied_audio_demand(&recipe(file.clone(), Some(truehd_copy())), true).expect("TrueHD");
    assert!(open_evidence(runtime.path(), &demand)
        .await
        .expect("absent")
        .is_none());
    prepare_evidence(runtime.path(), &file, &demand, STALL_AFTER)
        .await
        .expect("prepared");
    let evidence = open_evidence(runtime.path(), &demand)
        .await
        .expect("open")
        .expect("prepared evidence");
    let reference = testfixtures::source_audio_evidence(&file.path, demand.source);
    assert_eq!(evidence.header(), reference.header());
    // 12 s of 40-sample units; how many the encoder flushes at the end
    // differs by a few between ffmpeg versions.
    let units = evidence.header().units;
    assert!(units.abs_diff(14_400) <= 4, "{units} units");
    assert_eq!(evidence.width(), Some(40));
    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    evidence.read(0, units, &mut ours).expect("read");
    reference.read(0, units, &mut theirs).expect("read");
    assert_eq!(ours, theirs);
    drop(evidence);

    let path = evidence_path(runtime.path(), &demand);
    let mut bytes = std::fs::read(&path).expect("evidence bytes");
    // Another format version: removed, so it is prepared again.
    bytes[8] = bytes[8].wrapping_add(1);
    std::fs::write(&path, &bytes).expect("rewrite");
    assert!(open_evidence(runtime.path(), &demand)
        .await
        .expect("stale")
        .is_none());
    assert!(!path.exists(), "stale evidence is removed");
    // Truncated: refused and removed the same way.
    bytes[8] = bytes[8].wrapping_sub(1);
    std::fs::write(&path, &bytes[..bytes.len() - 5]).expect("truncate");
    assert!(open_evidence(runtime.path(), &demand)
        .await
        .expect("truncated")
        .is_none());
    assert!(!path.exists(), "truncated evidence is removed");
}

/// A source read that stalls ends the pass instead of holding its permit.
#[cfg(unix)]
#[tokio::test]
async fn a_stalled_evidence_pass_is_abandoned() {
    testfixtures::require_ffmpeg();
    let runtime = crate::test_tempdir().expect("runtime");
    // A FIFO nobody writes: ffmpeg's open of it never returns.
    let fifo = runtime.path().join("stalled.mkv");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo");
    assert!(status.success());
    let mut file = super::super::copy_preparation_fixture::media_file_at(fifo, 12_000);
    file.audio_streams = truehd_file().audio_streams;
    let demand =
        copied_audio_demand(&recipe(file.clone(), Some(truehd_copy())), true).expect("TrueHD");
    let started = Instant::now();
    let failure = prepare_evidence(runtime.path(), &file, &demand, Duration::from_secs(1))
        .await
        .expect_err("nothing was read");
    assert!(
        matches!(&failure, PassFailure::Transient(why) if why.contains("no progress")),
        "{failure:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// A preparation ends however its task does: a panic leaves its path
/// failed for a retry, not running forever.
#[tokio::test]
async fn a_panicking_preparation_is_not_left_running() {
    let path = PathBuf::from("/nonexistent/copied-audio/panicked");
    PREPARATIONS
        .lock()
        .expect("preparations")
        .running
        .insert(path.clone());
    let task = tokio::spawn({
        let path = path.clone();
        async move {
            let _running = Running { path, result: None };
            panic!("the pass panicked");
        }
    });
    assert!(task.await.is_err());
    let preparations = PREPARATIONS.lock().expect("preparations");
    assert!(!preparations.running.contains(&path));
    assert!(preparations
        .failed
        .get(&path)
        .is_some_and(|failed| !failed.permanent && failed.why.contains("panicked")));
}

/// What the source holds cannot change before its revision does: such a
/// failure is kept, never retried on a timer.
#[test]
fn a_failure_on_the_source_is_kept_for_its_revision() {
    let path = PathBuf::from("/nonexistent/copied-audio/unplaceable");
    drop(Running {
        path: path.clone(),
        result: Some(Err(PassFailure::Source("units cannot be placed".into()))),
    });
    assert!(PREPARATIONS
        .lock()
        .expect("preparations")
        .refusal(&path)
        .is_some());
    assert!(PREPARATIONS.lock().expect("preparations").failed[&path].permanent);
    let error = writing(
        io::Error::new(io::ErrorKind::InvalidData, "coincident"),
        "sealing",
    );
    assert!(matches!(error, PassFailure::Source(_)));
}

/// Evidence a generation disagreed with is prepared again once per source
/// revision; a second disagreement fails that revision for good.
#[test]
fn a_second_disagreement_fails_the_source_revision() {
    let mut preparations = Preparations::default();
    let path = PathBuf::from("/nonexistent/copied-audio/disagreed");
    preparations.disagreed(path.clone(), "first");
    assert!(preparations.refusal(&path).is_none(), "prepared again once");
    preparations.disagreed(path.clone(), "second");
    assert!(preparations.failed[&path].permanent);
    assert!(preparations
        .refusal(&path)
        .is_some_and(|(_, why)| why.contains("second")));
}

/// Remembered failures and re-preparations forget the oldest when full.
#[test]
fn remembered_paths_are_bounded() {
    let mut map = HashMap::new();
    let start = Instant::now();
    for n in 0..=REMEMBERED {
        let at = start + Duration::from_millis(n as u64);
        remember(&mut map, PathBuf::from(format!("/p/{n}")), at, |at| *at);
    }
    assert_eq!(map.len(), REMEMBERED);
    assert!(!map.contains_key(Path::new("/p/0")));
    assert!(map.contains_key(&PathBuf::from(format!("/p/{REMEMBERED}"))));
}

/// Only the file a rendition read is removed: a newer preparation
/// installed at the same path stays.
#[tokio::test]
async fn disagreeing_evidence_spares_a_newer_preparation() {
    testfixtures::require_ffmpeg();
    let runtime = crate::test_tempdir().expect("runtime");
    let file = truehd_file();
    let demand =
        copied_audio_demand(&recipe(file.clone(), Some(truehd_copy())), true).expect("TrueHD");
    prepare_evidence(runtime.path(), &file, &demand, STALL_AFTER)
        .await
        .expect("prepared");
    let held = open_evidence(runtime.path(), &demand)
        .await
        .expect("open")
        .expect("prepared evidence");
    let path = evidence_path(runtime.path(), &demand);
    let newer = path.with_extension("newer");
    std::fs::copy(&path, &newer).expect("copy");
    std::fs::rename(&newer, &path).expect("install a newer preparation");
    assert!(!remove_if_read(&held, &path).expect("compare"));
    assert!(path.exists());
    let current = open_evidence(runtime.path(), &demand)
        .await
        .expect("open")
        .expect("newer evidence");
    assert!(remove_if_read(&current, &path).expect("remove"));
    assert!(!path.exists());
}
