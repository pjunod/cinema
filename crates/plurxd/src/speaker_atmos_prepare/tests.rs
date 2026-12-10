use super::*;
use std::os::unix::fs::PermissionsExt;

/// Any uid that owns none of the test's files stands in for the service.
const OTHER_SERVICE: u32 = u32::MAX - 7;

fn stream(codec: &str, profile: Option<&str>) -> AudioStream {
    AudioStream {
        codec: codec.into(),
        profile: profile.map(Into::into),
        ..Default::default()
    }
}

#[test]
fn only_object_capable_soundtracks_are_eligible() {
    assert!(eligible(&stream(
        "truehd",
        Some("Dolby TrueHD + Dolby Atmos")
    )));
    assert!(eligible(&stream("eac3", None)));
    assert!(!eligible(&stream("truehd", Some("Dolby TrueHD"))));
    assert!(!eligible(&stream("ac3", None)));
    assert!(!eligible(&stream("dts", Some("DTS-HD MA + DTS:X"))));
}

fn wave(rf64: bool, data: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    let format = |bytes: &mut Vec<u8>| {
        bytes.extend_from_slice(b"fmt \x28\x00\x00\x00");
        bytes.extend_from_slice(&0xfffe_u16.to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&48_000_u32.to_le_bytes());
        bytes.extend_from_slice(&384_000_u32.to_le_bytes());
        bytes.extend_from_slice(&8_u16.to_le_bytes());
        bytes.extend_from_slice(&32_u16.to_le_bytes());
        bytes.extend_from_slice(&22_u16.to_le_bytes());
        bytes.extend_from_slice(&32_u16.to_le_bytes());
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&hex_literal("0300000000001000800000aa00389b71"));
    };
    if rf64 {
        let total = 104 + data;
        bytes.extend_from_slice(b"RF64");
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        bytes.extend_from_slice(b"WAVEds64\x1c\x00\x00\x00");
        bytes.extend_from_slice(&(total - 8).to_le_bytes());
        bytes.extend_from_slice(&data.to_le_bytes());
        bytes.extend_from_slice(&(data / 8).to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        format(&mut bytes);
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    } else {
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(
            &u32::try_from(60 + data)
                .expect("speaker Atmos test fixture")
                .to_le_bytes(),
        );
        bytes.extend_from_slice(b"WAVE");
        format(&mut bytes);
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(
            &u32::try_from(data)
                .expect("speaker Atmos test fixture")
                .to_le_bytes(),
        );
    }
    bytes
}

#[test]
fn complete_wave_accepts_only_the_renderer_format_at_its_exact_size() {
    let riff = wave(false, 800);
    assert_eq!(riff.len(), 68);
    assert!(complete_wave(&riff, 868));
    assert!(!complete_wave(&riff, 867), "truncated");
    assert!(!complete_wave(&riff, 876), "trailing bytes");
    let rf64 = wave(true, 1 << 33);
    assert_eq!(rf64.len(), 104);
    assert!(complete_wave(&rf64, 104 + (1 << 33)));
    assert!(!complete_wave(&rf64, 104 + (1 << 33) - 8));

    let mut mono = riff.clone();
    mono[22] = 1;
    assert!(!complete_wave(&mono, 868), "channel count");
    let mut pcm = riff.clone();
    pcm[44] = 1;
    assert!(!complete_wave(&pcm, 868), "integer subformat");
    let odd = wave(false, 804);
    assert!(!complete_wave(&odd, 872), "partial frame");
    let empty = wave(false, 0);
    assert!(!complete_wave(&empty, 68), "no samples");
    assert!(!complete_wave(&riff[..40], 868), "short header");
}

#[test]
fn timeline_accepts_one_tick_of_rounding_and_refuses_gaps() {
    // 40-sample TrueHD frames on a millisecond base round to 0, 1, 2, 3, 3...
    let packets: Vec<i64> = (0..1200_i64).map(|frame| frame * 40 / 48).collect();
    assert_eq!(
        continuous_timeline(&packets, (1, 1000), 40).expect("speaker Atmos test fixture"),
        48_000
    );
    let mut gap = packets.clone();
    for pts in &mut gap[600..] {
        *pts += 2;
    }
    assert!(continuous_timeline(&gap, (1, 1000), 40).is_err());
    assert!(
        continuous_timeline(&packets, (1, 100), 40).is_err(),
        "coarse base"
    );
    assert!(continuous_timeline(&[], (1, 1000), 40).is_err());
    assert!(continuous_timeline(&[-1], (1, 1000), 40).is_err());
    let eac3: Vec<i64> = (0..10).map(|frame| frame * 1536).collect();
    assert_eq!(
        continuous_timeline(&eac3, (1, 48_000), 1536).expect("speaker Atmos test fixture"),
        15_360
    );
}

#[test]
fn timeline_report_parses_time_base_and_packets() {
    let report = "time_base=1/1000\npts=0\npts=1\n\npts=2\n";
    let (base, packets) = parse_timeline(report.as_bytes()).expect("speaker Atmos test fixture");
    assert_eq!(base, (1, 1000));
    assert_eq!(packets, [0, 1, 2]);
    assert!(parse_timeline("time_base=1/1000\npts=N/A\n".as_bytes()).is_err());
    assert!(parse_timeline("pts=0\n".as_bytes()).is_err());
}

#[test]
fn source_probe_requires_zero_starts_48k_and_an_object_presentation() {
    let probe = |audio_start: &str, profile: &str, rate: &str| {
        format!(
            r#"{{"streams":[
              {{"codec_type":"video","codec_name":"hevc","start_time":"0.000000"}},
              {{"codec_type":"audio","codec_name":"ac3","sample_rate":"48000","start_time":"0.000000"}},
              {{"codec_type":"audio","codec_name":"truehd","profile":"{profile}","sample_rate":"{rate}","start_time":"{audio_start}"}}],
              "format":{{"duration":"123.456000"}}}}"#
        )
    };
    let atmos = "Dolby TrueHD + Dolby Atmos";
    let facts = source_facts(probe("0.000000", atmos, "48000").as_bytes(), 1)
        .expect("speaker Atmos test fixture");
    assert_eq!(
        facts,
        SourceFacts {
            codec: "truehd".into(),
            duration: 123.456
        }
    );
    assert!(source_facts(probe("0.007000", atmos, "48000").as_bytes(), 1).is_err());
    assert!(source_facts(probe("0.000000", "Dolby TrueHD", "48000").as_bytes(), 1).is_err());
    assert!(source_facts(probe("0.000000", atmos, "44100").as_bytes(), 1).is_err());
    assert!(
        source_facts(probe("0.000000", atmos, "48000").as_bytes(), 0).is_err(),
        "AC-3"
    );
    assert!(source_facts(probe("0.000000", atmos, "48000").as_bytes(), 2).is_err());
}

#[test]
fn eac3_frame_length_comes_from_the_first_sync_frame() {
    assert_eq!(
        eac3_samples_from_header(&[0x0b, 0x77, 0, 0, 0x30, 0]).expect("speaker Atmos test fixture"),
        1536
    );
    assert_eq!(
        eac3_samples_from_header(&[0x0b, 0x77, 0, 0, 0x00, 0]).expect("speaker Atmos test fixture"),
        256
    );
    assert!(eac3_samples_from_header(&[0, 0, 0, 0, 0, 0]).is_err());
}

#[test]
fn truehd_decode_must_be_one_complete_object_presentation() {
    let report = |skipped: u32, segments: &str| {
        format!(
            r#"{{"skippedFrames":{skipped},"concealedFrames":0,"presentations":[{{"index":3,"segments":{segments}}}]}}"#
        )
    };
    assert!(check_truehd_decode(report(0, r#"[{"objects":12}]"#).as_bytes()).is_ok());
    assert!(check_truehd_decode(report(1, r#"[{"objects":12}]"#).as_bytes()).is_err());
    assert!(check_truehd_decode(report(0, r#"[{"objects":0}]"#).as_bytes()).is_err());
    assert!(
        check_truehd_decode(report(0, r#"[{"objects":12},{"objects":10}]"#).as_bytes()).is_err()
    );
    assert!(check_truehd_decode(b"not json").is_err());
}

#[test]
fn render_report_must_consume_objects_and_match_the_timeline() {
    let report = |consumed: bool, samples: u64| {
        serde_json::json!({
            "object_metadata_consumed": consumed,
            "output": {"samples_per_channel": samples}
        })
    };
    assert!(check_render(&report(true, 480_000), 480_000, 10.0).is_ok());
    assert!(check_render(&report(false, 480_000), 480_000, 10.0).is_err());
    assert!(check_render(&report(true, 479_960), 480_000, 10.0).is_err());
    assert!(check_render(&report(true, 480_000), 480_000, 12.0).is_err());
}

struct Bundle {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

fn make_bundle() -> (Bundle, String) {
    let dir = tempfile::tempdir().expect("speaker Atmos test fixture");
    let root = std::fs::canonicalize(dir.path()).expect("speaker Atmos test fixture");
    let files = [
        (TRUEHDD, b"decoder".as_slice()),
        (DOTNET, b"runtime".as_slice()),
        (RENDERER, b"renderer".as_slice()),
        ("runtime/shared/lib.so", b"library".as_slice()),
    ];
    let mut manifest = String::new();
    for (name, bytes) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().expect("speaker Atmos test fixture"))
            .expect("speaker Atmos test fixture");
        std::fs::write(&path, bytes).expect("speaker Atmos test fixture");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o555))
            .expect("speaker Atmos test fixture");
        manifest.push_str(&format!(
            "{}  ./{name}\n",
            hex::encode(Sha256::digest(bytes))
        ));
    }
    std::fs::write(root.join(MANIFEST), &manifest).expect("speaker Atmos test fixture");
    std::fs::set_permissions(root.join(MANIFEST), std::fs::Permissions::from_mode(0o444))
        .expect("speaker Atmos test fixture");
    let pin = hex::encode(Sha256::digest(manifest.as_bytes()));
    (Bundle { _dir: dir, root }, pin)
}

fn writable(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .expect("speaker Atmos test fixture");
}

#[test]
fn bundle_verification_pins_the_manifest_and_every_file() {
    let (bundle, pin) = make_bundle();
    let renderer = verify_bundle_pinned(&bundle.root, &pin, OTHER_SERVICE)
        .expect("speaker Atmos test fixture");
    assert_eq!(renderer.digest, pin);
    assert_eq!(renderer.truehdd, bundle.root.join(TRUEHDD));
    assert!(
        verify_bundle_pinned(&bundle.root, RENDERER_MANIFEST_SHA256, OTHER_SERVICE).is_err(),
        "another bundle is not the supported one"
    );

    let library = bundle.root.join("runtime/shared/lib.so");
    writable(&library, 0o755);
    std::fs::write(&library, b"changed").expect("speaker Atmos test fixture");
    writable(&library, 0o555);
    assert!(verify_bundle_pinned(&bundle.root, &pin, OTHER_SERVICE).is_err());
}

#[test]
fn bundle_files_must_not_be_writable_by_the_service_or_others() {
    let (bundle, pin) = make_bundle();
    // SAFETY: geteuid has no preconditions.
    let owner = unsafe { libc::geteuid() };
    if owner != 0 {
        assert!(
            verify_bundle_pinned(&bundle.root, &pin, owner).is_err(),
            "files owned by the service could be replaced by it"
        );
    }
    writable(&bundle.root.join(DOTNET), 0o575);
    assert!(verify_bundle_pinned(&bundle.root, &pin, OTHER_SERVICE).is_err());
}

#[test]
fn bundle_entries_cannot_leave_the_bundle() {
    let (bundle, pin) = make_bundle();
    let outside = tempfile::tempdir().expect("speaker Atmos test fixture");
    let target = outside.path().join("renderer");
    std::fs::write(&target, b"renderer").expect("speaker Atmos test fixture");
    writable(&target, 0o555);
    let renderer = bundle.root.join(RENDERER);
    std::fs::remove_file(&renderer).expect("speaker Atmos test fixture");
    std::os::unix::fs::symlink(&target, &renderer).expect("speaker Atmos test fixture");
    assert!(verify_bundle_pinned(&bundle.root, &pin, OTHER_SERVICE).is_err());

    let (bundle, _) = make_bundle();
    let manifest = format!("{}  ../escape\n", hex::encode(Sha256::digest(b"x")));
    let manifest_path = bundle.root.join(MANIFEST);
    writable(&manifest_path, 0o644);
    std::fs::write(&manifest_path, &manifest).expect("speaker Atmos test fixture");
    writable(&manifest_path, 0o444);
    let pin = hex::encode(Sha256::digest(manifest.as_bytes()));
    assert!(verify_bundle_pinned(&bundle.root, &pin, OTHER_SERVICE).is_err());
}

#[test]
fn bundle_must_list_the_decoder_runtime_and_renderer() {
    let (bundle, _) = make_bundle();
    let manifest_path = bundle.root.join(MANIFEST);
    let manifest: String = std::fs::read_to_string(&manifest_path)
        .expect("speaker Atmos test fixture")
        .lines()
        .filter(|line| !line.ends_with(RENDERER))
        .map(|line| format!("{line}\n"))
        .collect();
    writable(&manifest_path, 0o644);
    std::fs::write(&manifest_path, &manifest).expect("speaker Atmos test fixture");
    writable(&manifest_path, 0o444);
    let pin = hex::encode(Sha256::digest(manifest.as_bytes()));
    assert!(verify_bundle_pinned(&bundle.root, &pin, OTHER_SERVICE).is_err());
}
