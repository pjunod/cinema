use super::*;

#[test]
fn dovi_reshape_pairing_proof_uses_a_delivery_raster_every_encoder_accepts() {
    use super::*;
    for encoder in [
        Encoder::Software,
        Encoder::Vaapi,
        Encoder::Qsv,
        Encoder::Nvenc,
        Encoder::VideoToolbox,
    ] {
        let args = dovi_reshape_probe_args(encoder);
        let (width, height) = HARDWARE_ENCODE_PROOF_RASTER;
        // AMD VA-API's floor is 128x128; the proof must not test below
        // the sizes the reshape is actually delivered at.
        assert!(width >= 1280 && height >= 720, "{encoder:?}");
        assert!(args.contains(&format!("color=size={width}x{height}:rate=1:color=black")));
        let filter = &args[args.iter().position(|a| a == "-vf").expect("filter") + 1];
        let production = Pipeline::DoviTonemapx
            .filters(Some(i64::from(width)), i64::from(height), Some("dovi"))
            .expect("production reshape chain");
        assert!(filter.starts_with(&production), "{encoder:?}: {filter}");
        assert!(filter.contains(&format!("apply_dovi=1,scale={width}:{height},")));
        assert!(!args
            .iter()
            .any(|a| a.contains("64x64") || a.contains("scale=64:64")));
    }
}

#[test]
fn hardware_main10_proofs_use_a_raster_every_hardware_encoder_accepts() {
    use super::*;
    let (width, height) = HARDWARE_ENCODE_PROOF_RASTER;
    // Intel QSV's HEVC Main10 encoder fails a 64x64 frame ("Invalid
    // FrameType"); AMD VA-API refuses anything under 128x128.
    assert!(width >= 1280 && height >= 720);
    let args = hardware_main10_probe_args(Encoder::Qsv).expect("QSV Main10 proof");
    assert!(args.contains(&format!("color=size={width}x{height}:rate=1:color=black")));
    assert!(!args.iter().any(|a| a.contains("64x64")));
    // The proof is the production device init, upload and encoder.
    let init = Encoder::Qsv.init_args();
    assert!(args
        .windows(init.len())
        .any(|window| window == init.as_slice()));
    let filter = &args[args.iter().position(|a| a == "-vf").expect("filter") + 1];
    assert_eq!(
        Some(filter.as_str()),
        Encoder::Qsv.filter_suffix_for(OutputGrade::Hdr10)
    );
    let encode = Encoder::Qsv.encode_args_for(
        OutputGrade::Hdr10,
        20_000,
        EffectiveRateControl::Vbr,
        false,
        None,
    );
    assert!(args
        .windows(encode.len())
        .any(|window| window == encode.as_slice()));
    assert!(encode.iter().any(|a| a == "main10"));
}

/// Owned-lab receipt 2026-10-02, defect 3: every QSV VOD generation logged
/// `WARN VOD producer diagnostic ... libva info: VA-API version 1.24.0`.
/// libva's start-up lines are informational; FFmpeg's own diagnostics and
/// `libva error:` lines stay actionable, in order.
#[test]
fn libva_info_lines_are_informational_not_producer_diagnostics() {
    let qsv_start = "libva info: VA-API version 1.24.0\n\
                         libva info: Trying to open /usr/lib/jellyfin-ffmpeg/lib/dri/iHD_drv_video.so\n\
                         libva info: Found init function __vaDriverInit_1_24\n\
                         libva info: va_openDriver() returns 0\n";
    let healthy = classify_diagnostic(qsv_start);
    assert_eq!(healthy.actionable, "");
    assert_eq!(healthy.informational.lines().count(), 4);
    assert!(healthy
        .informational
        .starts_with("libva info: VA-API version 1.24.0"));

    let decoder = "[h264 @ 0x5f5b2ef0c780] number of reference frames (0+5) exceeds max (4; probably corrupt input), discarding one";
    let driver = "libva error: /usr/lib/jellyfin-ffmpeg/lib/dri/iHD_drv_video.so init failed";
    let mixed = classify_diagnostic(&format!("{qsv_start}{decoder}\r\n\n{driver}\n"));
    assert_eq!(mixed.actionable, format!("{decoder}\n{driver}"));
    assert_eq!(mixed.informational, healthy.informational);

    // A recognised prefix later in a line is not the line's start.
    assert!(is_informational_diagnostic(
        "  libva info: VA-API version 1.24.0"
    ));
    assert!(!is_informational_diagnostic(driver));
    let quoted = "[mov @ 0x1] could not open 'libva info: x.mkv'";
    assert_eq!(classify_diagnostic(quoted).actionable, quoted);
    assert_eq!(classify_diagnostic(" \n\n"), ProducerDiagnostic::default());
}

#[tokio::test]
async fn producer_diagnostics_drain_but_retain_only_the_bounded_tail() {
    let input = [vec![b'x'; 24 * 1024], b"terminal filter error".to_vec()].concat();
    let tail = drain_diagnostics(input.as_slice()).await;
    assert_eq!(tail.len(), 8 * 1024);
    assert!(tail.ends_with("terminal filter error"));
}

/// A Compose file with an unset variable hands the process `PLURX_FFMPEG=`,
/// and spawning a binary named "" fails with an ENOENT that names nothing.
#[test]
fn an_empty_override_is_not_a_binary_name() {
    assert_eq!(resolve_bin(None, "ffmpeg"), "ffmpeg");
    assert_eq!(resolve_bin(Some(String::new()), "ffprobe"), "ffprobe");
    assert_eq!(
        resolve_bin(Some("/opt/jellyfin-ffmpeg/ffmpeg".to_owned()), "ffmpeg"),
        "/opt/jellyfin-ffmpeg/ffmpeg"
    );
}

/// Older builds print help and listings to stderr, so a probe that read
/// stdout alone would report every capability as absent on them.
#[test]
fn a_probe_reads_both_streams() {
    assert_eq!(merged_output(b"out\n", b"err\n"), "out\nerr\n");
    // Invalid UTF-8 is replaced rather than dropped: a lossy byte must not
    // take the rest of the listing with it.
    assert!(merged_output(&[0xff, b'\n'], b"dovi_rpu\n").ends_with("dovi_rpu\n"));
}

/// `-bsfs` lists exactly one filter per line. A substring search would
/// claim `dovi_rpu` on any build whose listing merely mentions it — and
/// then every Dolby Vision remux would fail at session start.
#[test]
fn a_bitstream_filter_is_matched_on_a_whole_line() {
    let listing = "Bitstream filters:\n  h264_mp4toannexb\n  dovi_rpu\n  hevc_metadata\n";
    assert!(declares_bsf(listing, "dovi_rpu"));
    assert!(!declares_bsf(listing, "av1_metadata"));
    // The failure the whole-line rule exists for.
    assert!(!declares_bsf(
        "  hevc_metadata (see also dovi_rpu)\n",
        "dovi_rpu"
    ));
}

#[test]
fn a_dolby_vision_renderer_option_is_matched_as_a_declaration() {
    assert!(declares_filter_option(
            "   apply_dovi <boolean> ..FV....... Apply Dolby Vision metadata if possible (default true)\n",
            "apply_dovi"
        ));
    assert!(!declares_filter_option(
        "   tonemap <int> ..FV....... used with apply_dovi\n",
        "apply_dovi"
    ));
    assert!(!declares_filter_option(
        "   apply_dovi_legacy <boolean> ..FV.......\n",
        "apply_dovi"
    ));
}

#[test]
fn pacing_caps_come_from_the_help_text() {
    // ffmpeg 6.1+: both flags.
    let modern = "  -re                 read input at native frame rate\n  \
                      -readrate speed     read input at specified rate\n  \
                      -readrate_initial_burst seconds  initial burst\n";
    let caps = parse_pacing_caps(modern);
    assert!(caps.readrate);
    assert!(caps.initial_burst);

    // ffmpeg 5.1–6.0: rate limiting but no burst.
    let caps = parse_pacing_caps("  -readrate speed     read input at specified rate\n");
    assert!(caps.readrate);
    assert!(!caps.initial_burst);

    // Older: neither. Must not be fooled by the substring in -re's help.
    let caps = parse_pacing_caps(
        "  -re                 read input at native frame rate; equivalent to -readrate 1\n",
    );
    assert!(!caps.readrate);
    assert!(!caps.initial_burst);
}

#[test]
fn burst_probe_classifies_honoured_inert_and_failed_measurements() {
    let declared = PacingCaps {
        readrate: true,
        initial_burst: true,
    };
    let honoured = classify_burst(declared, Ok(Duration::from_millis(599)));
    assert!(honoured.initial_burst);
    assert_eq!(
        honoured.resolve(2.0, 90.0, true).args(),
        vec!["-readrate_initial_burst", "90.0", "-readrate", "2.00"]
    );
    for probe in [
        Ok(Duration::from_millis(600)),
        Ok(Duration::from_secs(1)),
        Err("probe failed".to_owned()),
    ] {
        let corrected = classify_burst(declared, probe);
        assert!(!corrected.initial_burst);
        assert_eq!(
            corrected.resolve(2.0, 90.0, true).args(),
            vec!["-readrate", "2.00"]
        );
    }
}

#[test]
fn burst_probe_applies_pacing_to_the_input() {
    let args = burst_probe_args();
    let input = args
        .iter()
        .position(|arg| *arg == "-i")
        .expect("the probe must declare its synthetic input");
    for option in ["-readrate_initial_burst", "-readrate"] {
        let option_index = args
            .iter()
            .position(|arg| *arg == option)
            .unwrap_or_else(|| panic!("the probe must pass {option}"));
        assert!(
            option_index < input,
            "{option} is an input option and must precede -i: {args:?}"
        );
    }
}

#[test]
fn resolve_matches_the_build_and_the_caller() {
    let modern = PacingCaps {
        readrate: true,
        initial_burst: true,
    };
    assert_eq!(
        modern.resolve(2.0, 90.0, true).args(),
        vec!["-readrate_initial_burst", "90.0", "-readrate", "2.00"]
    );
    // Rate 0 means "unpaced" — emit nothing, whatever the build supports.
    assert!(modern.resolve(0.0, 90.0, true).args().is_empty());

    // 5.1–6.0: the rate lands, the burst clause is dropped.
    let rate_only = PacingCaps {
        readrate: true,
        initial_burst: false,
    };
    assert_eq!(
        rate_only.resolve(2.5, 90.0, true).args(),
        vec!["-readrate", "2.50"]
    );

    // Pre-5.1 splits by caller: copy degrades to realtime, transcode to
    // nothing (it was never paced, so `-re` would be a new cap).
    let ancient = PacingCaps::default();
    assert_eq!(ancient.resolve(2.0, 90.0, true).args(), vec!["-re"]);
    assert!(ancient.resolve(2.0, 90.0, false).args().is_empty());
}

/// The Main10 decode probe proves the GPU decoded the clip by handing the
/// picture to a filter that accepts only VA-API surfaces. It must never
/// download the picture to system memory: that copy, which the renderer
/// never makes, crashed the shipped FFmpeg in about one probe in nine, and
/// every crash sent the node's Dolby Vision windows to software decode.
#[test]
fn the_main10_decode_probe_keeps_the_picture_on_the_gpu() {
    let args: Vec<String> = super::hevc_main10_decode_probe_args(
        "/dev/dri/renderD128",
        std::path::Path::new("/scratch/main10.mkv"),
    )
    .into_iter()
    .map(|arg| arg.into_string().expect("utf-8 argument"))
    .collect();
    let input = args.iter().position(|arg| arg == "-i").expect("input");
    assert_eq!(args[input + 1], "/scratch/main10.mkv");
    for pair in [
        ["-hwaccel", "vaapi"],
        ["-hwaccel_device", "/dev/dri/renderD128"],
        ["-hwaccel_output_format", "vaapi"],
    ] {
        let at = args.iter().position(|arg| arg == pair[0]).expect(pair[0]);
        assert!(
            at < input && args[at + 1] == pair[1],
            "{pair:?} in {args:?}"
        );
    }
    let filter = args.iter().position(|arg| arg == "-vf").expect("filter");
    assert!(filter > input, "{args:?}");
    // A real VA-API render: a same-size, same-format scale_vaapi is a
    // passthrough that never waits for the decoded surface.
    assert_eq!(args[filter + 1], "scale_vaapi=w=iw/2:h=ih/2:format=p010");
    assert!(
        !args
            .iter()
            .any(|arg| arg.contains("hwdownload") || arg.contains("hwmap")),
        "the probe copies the picture off the GPU: {args:?}"
    );
}

/// The F+ first-packet identity's exit statuses, classified by the shared
/// runner step. The SIGKILL wording is the one revision 5 of the index failure
/// policy reopens (`FragmentIndexOutcome::state`).
#[cfg(unix)]
#[test]
fn an_f_plus_identity_exit_is_classified_by_its_status() {
    use std::os::unix::process::ExitStatusExt;
    let outcome = |raw| super::BoundedCommandOutcome {
        status: std::process::ExitStatus::from_raw(raw),
        output: Ok(super::BoundedOutput {
            stdout: Vec::new(),
            stderr: Vec::new(),
        }),
    };
    assert_eq!(
        super::held_probe_outcome("F+ first packet identity", outcome(libc::SIGKILL)).err(),
        Some(super::HeldProbeError::Interrupted(
            "F+ first packet identity exited signal: 9 (SIGKILL)".into()
        ))
    );
    assert_eq!(
        super::held_probe_outcome("F+ first packet identity", outcome(256)).err(),
        Some(super::HeldProbeError::Failed(
            "F+ first packet identity exited exit status: 1".into()
        ))
    );
    assert!(super::held_probe_outcome("F+ first packet identity", outcome(0)).is_ok());
}
