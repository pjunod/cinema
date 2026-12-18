use super::*;
use plurx_core::testfixtures;

pub(in crate::vodserve) fn truehd_file() -> MediaFile {
    let mut file = super::super::copy_preparation_fixture::media_file_at(
        testfixtures::source_with_truehd(),
        12_000,
    );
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
    assert_eq!(generation_seek_entry(&plan, 0, true), 0);
    assert_eq!(generation_seek_entry(&plan, 3, false), 3);
    assert_eq!(generation_seek_entry(&plan, 3, true), 2);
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
    prepare_evidence(runtime.path(), &opus, &demand)
        .await
        .expect("prepared");
    let evidence = open_evidence(runtime.path(), &demand)
        .await
        .expect("open")
        .expect("prepared evidence");
    let reference = testfixtures::source_audio_evidence(&opus.path, demand.source);
    assert_eq!(evidence.header(), reference.header());
    assert_eq!(evidence.header().width, 0);
    let units = evidence.header().units;
    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    evidence.read(0, units, &mut ours).expect("read");
    reference.read(0, units, &mut theirs).expect("read");
    assert_eq!(ours, theirs);

    let file = truehd_file();
    let demand =
        copied_audio_demand(&recipe(file.clone(), Some(truehd_copy())), true).expect("TrueHD");
    assert!(open_evidence(runtime.path(), &demand)
        .await
        .expect("absent")
        .is_none());
    prepare_evidence(runtime.path(), &file, &demand)
        .await
        .expect("prepared");
    let evidence = open_evidence(runtime.path(), &demand)
        .await
        .expect("open")
        .expect("prepared evidence");
    let reference = testfixtures::source_audio_evidence(&file.path, demand.source);
    assert_eq!(evidence.header(), reference.header());
    assert_eq!(evidence.header().units, 14_400);
    assert_eq!(evidence.header().width, 40);
    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    evidence.read(0, 14_400, &mut ours).expect("read");
    reference.read(0, 14_400, &mut theirs).expect("read");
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
