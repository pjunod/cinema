use super::*;

use crate::domain::MediaFile;

fn hevc_dv() -> MediaFile {
    MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 1,
        item_id: 1,
        path: "/library/film.mkv".into(),
        size: 1,
        mtime: 1,
        duration_ms: Some(600_000),
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        video_codec_tag: None,
        field_order: None,
        video_profile: Some("Main 10".into()),
        width: Some(3840),
        height: Some(2160),
        bit_depth: Some(10),
        hdr: Some("dolby_vision".into()),
        hdr_format: Some("Profile 5".into()),
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        hdr10plus_authored: None,
        bitrate: Some(60_000_000),
        audio_streams: vec![],
        subtitle_streams: vec![],
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: crate::domain::DolbyVisionFacts::default(),
    }
}

#[test]
fn shared_index_fingerprint_argv_preserves_previous_recipes() {
    let mut avc = hevc_dv();
    avc.video_codec = Some("h264".into());
    avc.hdr = None;
    avc.hdr_format = None;
    let hevc = hevc_dv();
    let ordinary = CopyVideoOptions::new(false, false);
    let retained = CopyVideoOptions::new(true, true).with_parameter_set_retention(true);
    let refit = ordinary
        .with_dolby_vision_conversion(true)
        .with_dolby_vision_refit(Some([1; 32]));
    let generated = ordinary.with_hdr10plus_generated(Some([2; 32]));
    assert!(refit.dolby_vision_refit().is_some());
    assert!(generated.hdr10plus_generated().is_some());
    let landing_revision = format!(
        "--plurx-copy-landing-clock={}",
        crate::segplan::COPY_LANDING_CLOCK_REVISION
    );
    for (source, options, had_landing_revision) in [
        (&avc, ordinary, true),
        (&hevc, ordinary, true),
        (&hevc, retained, true),
        (&hevc, refit, false),
        (&hevc, generated, false),
    ] {
        let mut original = copy_video_args(source, options);
        if had_landing_revision {
            original.push(landing_revision.clone());
        }
        let shared = indexed_copy_video_args(source, options);
        assert_eq!(shared, original);
        assert_eq!(
            crate::segplan::argv_fingerprint(&shared),
            crate::segplan::argv_fingerprint(&original),
        );
    }
}

#[test]
fn retained_parameter_sets_keep_hls_sample_entries_and_preserve_needed_updates() {
    for (hdr, label, compatibility, preserve, sample_entry) in [
        (None, None, None, false, "hvc1"),
        (
            Some("dolby_vision"),
            Some("Profile 5"),
            Some(0),
            true,
            "dvh1",
        ),
        (
            Some("dolby_vision"),
            Some("Profile 5"),
            Some(0),
            false,
            "hvc1",
        ),
        (
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 8.1 (HDR10-compatible)"),
            Some(1),
            true,
            "hvc1",
        ),
    ] {
        let mut file = hevc_dv();
        file.hdr = hdr.map(str::to_owned);
        file.hdr_format = label.map(str::to_owned);
        file.dolby_vision.bl_compat_id = compatibility;
        file.dolby_vision.profile = compatibility.map(|compat| if compat == 0 { 5 } else { 8 });
        let ordinary = CopyVideoOptions::new(false, preserve);
        let retained = ordinary.with_parameter_set_retention(true);
        let ordinary_args = copy_video_args(&file, ordinary);
        assert!(
            contains_run(&ordinary_args, &["-tag:v".to_owned(), sample_entry.to_owned()]),
            "ordinary sample entry follows the source's authoritative compatibility {compatibility:?}: {ordinary_args:?}"
        );
        for args in [
            copy_video_args(&file, retained),
            copy_index_pipe_args(&file, retained),
            copy_pipe_args_with_dolby_vision(&file, 0.0, None, true, Pacing::unpaced(), retained),
        ] {
            assert!(
                contains_run(&args, &["-tag:v".to_owned(), sample_entry.to_owned()]),
                "retention cannot silently change the HLS sample-entry promise: {args:?}"
            );
            assert!(
                !args.iter().any(|arg| arg.contains("remove_types=32-34")),
                "retention must preserve the updates required to decode the original pixels: {args:?}"
            );
        }
        assert_ne!(
            crate::segplan::argv_fingerprint(&ordinary_args),
            crate::segplan::argv_fingerprint(&copy_video_args(&file, retained)),
            "a retaining recipe cannot alias destructive header stripping"
        );
    }
}

/// The index and the production pipe must agree about the video, because
/// the index is a list of output byte counts and the landing matcher
/// compares them. A drift here is not a stale index, it is a wrong one.
#[test]
fn the_index_pipe_carries_the_production_pipes_video_arguments() {
    for preserve in [false, true] {
        for dovi in [false, true] {
            let file = hevc_dv();
            let production = copy_pipe_args_with_dolby_vision(
                &file,
                0.0,
                None,
                true,
                Pacing::unpaced(),
                CopyVideoOptions::new(dovi, preserve),
            );
            let video_options = CopyVideoOptions::new(dovi, preserve);
            let index = copy_index_pipe_args(&file, video_options);
            let video = copy_video_args(&file, video_options);
            assert!(
                contains_run(&production, &video),
                "production pipe lost the video arguments: {production:?}"
            );
            // The index carries the production filters and nothing else:
            // the configuration proof reads the source tap, not a trace.
            assert!(!index.iter().any(|arg| arg.contains("trace_headers")));
            let observed = index.clone();
            assert!(
                contains_run(&observed, &video),
                "index pipe changed production video arguments: {index:?}"
            );
        }
    }
}

#[test]
fn the_index_pipe_maps_no_audio_and_never_seeks() {
    let file = hevc_dv();
    let args = copy_index_pipe_args(&file, CopyVideoOptions::new(false, false));
    assert!(args.contains(&"-an".to_owned()));
    assert!(!args.iter().any(|a| a.starts_with("0:a:")));
    assert!(!args.contains(&"-ss".to_owned()));
    assert!(!args.contains(&"-noaccurate_seek".to_owned()));
    assert!(!args.contains(&"-readrate".to_owned()));
    assert!(args.ends_with(&["-f".to_owned(), "mp4".to_owned(), "pipe:1".to_owned()]));
}

/// The fingerprint must move when the video branch moves and stay put when
/// the file merely moves, which is the whole reason it is not a digest of
/// the entire argv.
#[test]
fn the_video_fingerprint_tracks_the_branch_not_the_path() {
    let file = hevc_dv();
    let mut moved = hevc_dv();
    moved.path = "/other/place/film.mkv".into();
    let stripped = crate::segplan::argv_fingerprint(&copy_video_args(
        &file,
        CopyVideoOptions::new(false, false),
    ));
    let preserved = crate::segplan::argv_fingerprint(&copy_video_args(
        &file,
        CopyVideoOptions::new(false, true),
    ));
    let relocated = crate::segplan::argv_fingerprint(&copy_video_args(
        &moved,
        CopyVideoOptions::new(false, false),
    ));
    assert_ne!(
        stripped, preserved,
        "preserving Dolby Vision changes the copied NAL stream, so it must \
             change the fingerprint"
    );
    assert_eq!(stripped, relocated, "a moved file is not a new pipeline");
}

#[test]
fn minimal_hevc_configuration_rebuilds_complete_muxer_extradata() {
    let mut file = hevc_dv();
    file.hdr = Some("hdr10".into());
    file.hdr_format = Some("HDR10".into());
    let probe = r#"{
            "streams": [
                {"codec_type":"video","codec_name":"mjpeg","extradata_size":23,
                 "disposition":{"attached_pic":1}},
                {"codec_type":"video","codec_name":"hevc","extradata_size":23,
                 "disposition":{"attached_pic":0}}
            ]
        }"#;
    assert!(hevc_parameter_set_promotion_required(&file, Some(probe)));

    let ordinary = copy_video_args(&file, CopyVideoOptions::new(false, false));
    let promoted = copy_video_args(
        &file,
        CopyVideoOptions::new(false, false).with_parameter_set_promotion(true),
    );
    assert!(
        ordinary.join(" ").contains("remove_types=32-34"),
        "ordinary HEVC must retain the hvc1 boundary-stutter fix"
    );
    assert!(
        promoted
            .join(" ")
            .contains("-bsf:v hevc_mp4toannexb,extract_extradata"),
        "the in-band VPS/SPS/PPS must become muxer extradata: {promoted:?}"
    );
    assert!(!promoted.join(" ").contains("32-34"), "{promoted:?}");
    assert_ne!(
        crate::segplan::argv_fingerprint(&ordinary),
        crate::segplan::argv_fingerprint(&promoted),
        "old failed indexes must not alias the repaired pipeline"
    );

    file.hdr = Some("dolby_vision".into());
    let stripped_dv = copy_video_args(
        &file,
        CopyVideoOptions::new(true, false).with_parameter_set_promotion(true),
    )
    .join(" ");
    assert!(
        stripped_dv.contains(
            "dovi_rpu=strip=1,hevc_mp4toannexb,extract_extradata,\
                 filter_units=remove_types=62-63"
        ),
        "DV metadata is still stripped while hvcC is rebuilt: {stripped_dv}"
    );
    assert!(!stripped_dv.contains("32-34"), "{stripped_dv}");
}

#[test]
fn channel_playback_repair_native_hls_keeps_parameter_set_promotion() {
    let file = hevc_dv();
    let args = hls_copy_args_with_dolby_vision(
        &file,
        6275.560,
        None,
        true,
        Pacing::unpaced(),
        CopyVideoOptions::new(false, false).with_parameter_set_promotion(true),
        "/tmp/channel-repair",
    );
    let joined = args.join(" ");

    assert!(
        joined.contains("-bsf:v hevc_mp4toannexb,extract_extradata"),
        "native HLS retry lost the normalization that rebuilds hvcC: {joined}"
    );
    assert!(joined.contains("-hls_segment_type fmp4"), "{joined}");
    assert!(!joined.contains("remove_types=32-34"), "{joined}");
}

#[test]
fn populated_or_non_hevc_configuration_does_not_request_promotion() {
    let file = hevc_dv();
    let populated = r#"{"streams":[{"codec_type":"video","extradata_size":97}]}"#;
    assert!(!hevc_parameter_set_promotion_required(
        &file,
        Some(populated)
    ));

    let mut h264 = file;
    h264.video_codec = Some("h264".into());
    let minimal = r#"{"streams":[{"codec_type":"video","extradata_size":23}]}"#;
    assert!(!hevc_parameter_set_promotion_required(&h264, Some(minimal)));
}

/// No argv that reaches an exec carries a plurx marker.
///
/// `DV_CONVERT_MARKER` exists to be fingerprinted, and it is deliberately
/// not a valid ffmpeg option — which means the day it reaches a child
/// process, every copy session and every index build for a converted title
/// dies at startup with "Unrecognized option". The marker is added in
/// `copy_video_args` and removed in exactly two places; this is the test
/// that says so, over every public builder in this module that produces an
/// argv a caller execs. They all funnel through `copy_input_args` or
/// `copy_index_pipe_args_with_input`, which is why two strip sites suffice
/// — but the funnel is an implementation detail, and a refactor that
/// widened it would be caught here rather than on a node.
#[test]
fn no_executed_argv_carries_a_plurx_marker() {
    let file = hevc_dv();
    let convert = CopyVideoOptions::new(true, false).with_dolby_vision_conversion(true);

    // The recipe carries it — that is the point of it existing.
    let recipe = copy_video_args(&file, convert);
    assert!(
        recipe.iter().any(|arg| arg == DV_CONVERT_MARKER),
        "the fingerprinted recipe must carry the marker: {recipe:?}"
    );

    let executed: Vec<(&str, Vec<String>)> = vec![
        (
            "copy pipe",
            copy_pipe_args_with_dolby_vision(&file, 0.0, None, true, Pacing::unpaced(), convert),
        ),
        ("index pipe", copy_index_pipe_args(&file, convert)),
        (
            "index pipe with input",
            copy_index_pipe_args_with_input(&file, "pipe:3", convert),
        ),
        (
            "hls copy",
            hls_copy_args_with_dolby_vision(
                &file,
                0.0,
                None,
                true,
                Pacing::unpaced(),
                convert,
                "/tmp/out",
            ),
        ),
        (
            "hls copy with sequence",
            hls_copy_args_with_sequence(
                &file,
                0.0,
                None,
                true,
                Pacing::unpaced(),
                convert,
                7,
                "init.mp4",
                "/tmp/out",
            ),
        ),
    ];
    for (name, args) in executed {
        assert!(
            !args.iter().any(|arg| arg.starts_with("--plurx-")),
            "{name} would hand ffmpeg a plurx marker: {args:?}"
        );
    }

    // And a stripped argv is otherwise the recipe, so the marker is the
    // only thing the two ever disagree about.
    assert_eq!(
        strip_plurx_markers(&recipe),
        copy_video_args(&file, CopyVideoOptions::new(true, true)),
        "stripping the marker must leave the preserving copy's arguments"
    );
}

/// The marker follows the source, not the flag.
///
/// It reserves a fragment-index identity, so the rule is that two argvs
/// differ exactly when the bytes they produce differ. Two shapes get that
/// wrong in opposite directions, and neither is reachable through today's
/// decider — which is the reason to hold the invariant in the builder
/// rather than rely on the decider to keep holding it.
#[test]
fn the_conversion_marker_tracks_the_source_and_not_the_flag() {
    let convert = CopyVideoOptions::new(true, false).with_dolby_vision_conversion(true);
    let carries = |file: &MediaFile, options| {
        copy_video_args(file, options)
            .iter()
            .any(|arg| arg == DV_CONVERT_MARKER)
    };

    // Plain HDR10 HEVC: there is no Dolby Vision to convert, so a set flag
    // must not earn a third index identity for a pipeline byte-identical
    // to the second.
    let mut hdr10 = hevc_dv();
    hdr10.hdr = Some("hdr10".into());
    hdr10.hdr_format = Some("HDR10".into());
    assert!(!carries(&hdr10, convert));
    assert_eq!(
        crate::segplan::argv_fingerprint(&copy_video_args(&hdr10, convert)),
        crate::segplan::argv_fingerprint(&copy_video_args(
            &hdr10,
            CopyVideoOptions::new(true, true)
        )),
        "an unconverted pipeline must not fork an index"
    );

    // A non-HEVC source: the marker lives outside the HEVC branch, so a
    // converted identity can never collide with an unconverted one. If it
    // did, an index built for one would be served for the other.
    let mut h264 = hevc_dv();
    h264.video_codec = Some("h264".into());
    assert!(carries(&h264, convert), "the marker is not HEVC-only");
    assert_ne!(
        crate::segplan::argv_fingerprint(&copy_video_args(&h264, convert)),
        crate::segplan::argv_fingerprint(&copy_video_args(
            &h264,
            CopyVideoOptions::new(true, true)
        )),
        "a converting copy must never share an identity with a plain one"
    );
}

/// The sample entry and the bitstream filter come from the stored columns,
/// not only from the label.
///
/// The two facts answer one question — is this Dolby Vision's base layer
/// watchable — and `playback` has read the column first since M2. When
/// this side read only the label, a row with the columns populated and no
/// label diverged: the decider called the base HDR10-compatible and routed
/// a preserving copy, while this builder took the Profile 5 branch and
/// rendered `-tag:v dvh1` with **no `-bsf:v` at all**, so NAL types 32-34
/// went unfiltered and the `hvc1` boundary-stutter fix was silently off.
#[test]
fn a_column_only_source_row_renders_the_compatible_base_arguments() {
    let row = |compat: Option<i64>, label: Option<&str>| {
        let mut file = hevc_dv();
        file.hdr_format = label.map(str::to_owned);
        file.dolby_vision.profile = Some(7);
        file.dolby_vision.bl_compat_id = compat;
        file
    };
    let preserving = CopyVideoOptions::new(true, true);

    // 1 and 6 are HDR10 bases and 4 is HLG; all three are watchable
    // without a Dolby Vision decoder, which is what the tag and the filter
    // turn on. No label at all, so only the column can answer.
    for compat in [1, 4, 6] {
        let rendered = copy_video_args(&row(Some(compat), None), preserving).join(" ");
        assert!(
            rendered.contains("-tag:v hvc1"),
            "compatibility id {compat} is a watchable base: {rendered}"
        );
        assert!(
            rendered.contains("-bsf:v filter_units=remove_types=32-34"),
            "…so the parameter-set filtering must still run: {rendered}"
        );
    }

    // 2 is an SDR base and 0 is none: neither is watchable, so preserved
    // Dolby Vision keeps the `dvh1` entry and skips the filter, exactly as
    // Profile 5 does.
    for compat in [0, 2] {
        let rendered = copy_video_args(&row(Some(compat), None), preserving).join(" ");
        assert!(
            rendered.contains("-tag:v dvh1"),
            "compatibility id {compat} has no watchable base: {rendered}"
        );
        assert!(!rendered.contains("-bsf:v"), "{rendered}");
    }

    // The column outranks the label, in both directions. A row where they
    // disagree cannot be produced by today's scanner — the label is
    // derived from these same columns — but the precedence has to match
    // `playback`'s or the decider and the builder describe two streams.
    let contradicted = copy_video_args(&row(Some(2), Some("HDR10-compatible")), preserving);
    assert!(contradicted.join(" ").contains("-tag:v dvh1"));
    let rescued = copy_video_args(&row(Some(1), Some("Dolby Vision · Profile 5")), preserving);
    assert!(rescued.join(" ").contains("-tag:v hvc1"));
}

/// The stale-record predicate agrees with the filter it compensates for.
///
/// The two are one decision, and this is the assertion that keeps them so.
/// The predicate must be true for exactly the branches whose filter removes
/// the Dolby Vision NAL units *without* `dovi_rpu` — the only ones where
/// the DOVI side data survives into the muxer and becomes a record over a
/// stream that has neither layer. Derived from the rendered filter rather
/// than restated, so a future branch cannot be added to one and forgotten
/// in the other.
#[test]
fn the_stale_record_predicate_matches_every_filter_that_leaves_one() {
    for hdr in [Some("dolby_vision"), Some("hdr10"), None] {
        for have_dovi_bsf in [false, true] {
            for preserve in [false, true] {
                for convert in [false, true] {
                    let filter = hevc_copy_bsf_for_copy(hdr, have_dovi_bsf, preserve, convert);
                    // Removes the RPU units (62) by type, and does not ask
                    // ffmpeg to drop the side data they were described by.
                    let strips_the_layers_only =
                        filter.contains("62-63") && !filter.contains("dovi_rpu");
                    assert_eq!(
                        copy_leaves_a_stale_dolby_vision_record(
                            hdr,
                            have_dovi_bsf,
                            preserve,
                            convert
                        ),
                        strips_the_layers_only,
                        "hdr={hdr:?} dovi_bsf={have_dovi_bsf} preserve={preserve} \
                             convert={convert} rendered {filter}"
                    );
                }
            }
        }
    }
    // And it is not vacuous: the branch exists.
    assert!(copy_leaves_a_stale_dolby_vision_record(
        Some("dolby_vision"),
        false,
        false,
        false
    ));

    // The same equality against the OTHER filter builder. `copy_video_args`
    // hand-rolls its filter list on the parameter-set-promotion branch
    // instead of calling `hevc_copy_bsf_for_copy`, so the predicate's
    // agreement with it is a separate fact and held only by luck until
    // this asserted it.
    for hdr in [Some("dolby_vision"), Some("hdr10"), None] {
        for have_dovi_bsf in [false, true] {
            for preserve in [false, true] {
                for convert in [false, true] {
                    for promote in [false, true] {
                        let mut file = hevc_dv();
                        file.hdr = hdr.map(str::to_owned);
                        let options = CopyVideoOptions::new(have_dovi_bsf, preserve)
                            .with_parameter_set_promotion(promote)
                            .with_dolby_vision_conversion(convert);
                        let args = copy_video_args(&file, options);
                        let filter = args
                            .windows(2)
                            .find(|pair| pair[0] == "-bsf:v")
                            .map(|pair| pair[1].clone())
                            .unwrap_or_default();
                        let strips_the_layers_only = (filter.contains("62-63")
                            || filter.contains("remove_types=62-63"))
                            && !filter.contains("dovi_rpu");
                        assert_eq!(
                            options.leaves_a_stale_dolby_vision_record(&file),
                            strips_the_layers_only,
                            "hdr={hdr:?} dovi_bsf={have_dovi_bsf} preserve={preserve} \
                                 convert={convert} promote={promote} rendered {filter}"
                        );
                    }
                }
            }
        }
    }
}

/// A converting copy preserves the RPUs it converts.
///
/// The trap this closes: the decider reaches the conversion through a
/// client that refuses Profile 7, which is the same client it answers
/// `preserve = false` for. That renders `dovi_rpu=strip=1,…|62-63`, which
/// deletes the type-62 units — the conversion would find none, report
/// success, and serve plain HDR10 under a Profile 8.1 label.
#[test]
fn converting_dolby_vision_never_renders_a_stripping_bitstream_filter() {
    // The only source shape the conversion is ever reached for: Profile 7
    // over an HDR10-compatible base. The Profile 5 fixture would take the
    // parameter-set promotion branch instead and render no `-bsf:v` at
    // all, which would let this test pass for the wrong reason.
    let mut file = hevc_dv();
    file.hdr_format = Some(
        "Dolby Vision, Version 1.0, dvhe.07.06, BL+EL+RPU, \
                                HDR10-compatible / SMPTE ST 2086, HDR10"
            .into(),
    );

    for asked_preserve in [false, true] {
        let options =
            CopyVideoOptions::new(true, asked_preserve).with_dolby_vision_conversion(true);
        assert!(
            options.preserves_dolby_vision(),
            "converting implies preserving, whatever the caller asked for"
        );

        let rendered = copy_video_args(&file, options).join(" ");
        assert!(
            !rendered.contains("dovi_rpu=strip=1"),
            "the RPUs the conversion reads must survive the bsf: {rendered}"
        );
        assert!(
            !rendered.contains("62-63"),
            "…and so must their NAL type: {rendered}"
        );
        assert!(
            rendered.contains("filter_units=remove_types=32-34|63"),
            "the parameter-set filtering still applies, and the enhancement \
                 layer goes with it: {rendered}"
        );
        assert!(
            !rendered.contains("62"),
            "type 62 is the RPU — removing it would leave nothing for the \
                 rewrite after the muxer to convert: {rendered}"
        );
        // A compatible base keeps the `hvc1` sample entry — the Profile
        // 8.1 the conversion produces is an enhancement of HDR10, and the
        // profile is advertised by SUPPLEMENTAL-CODECS, not by the tag.
        assert!(
            rendered.contains("-tag:v hvc1"),
            "a converted stream is HDR10-compatible: {rendered}"
        );
    }

    // Turning the conversion off again leaves the caller's answer alone —
    // the coercion is one-way, so it cannot silently promote an ordinary
    // stripping copy into a preserving one.
    let off = CopyVideoOptions::new(true, false).with_dolby_vision_conversion(false);
    assert!(!off.preserves_dolby_vision());
    assert!(!off.converts_dolby_vision());
}

/// The parameter-set promotion branch drops the enhancement layer too.
///
/// That branch rebuilds the hvcC for a source whose VPS/SPS/PPS live only
/// in band, and a Profile 7 title with a 23-byte hvcC reaches it like any
/// other. It was the one path where a converting copy rendered an argv
/// byte-identical to a preserving one — so the enhancement layer survived
/// into a stream whose configuration record says it has none, and the two
/// pipelines were told apart only by the marker.
#[test]
fn a_converting_copy_drops_the_enhancement_layer_on_the_promotion_branch_too() {
    let mut file = hevc_dv();
    file.hdr_format =
        Some("Dolby Vision, Version 1.0, dvhe.07.06, BL+EL+RPU, HDR10-compatible".into());
    file.dolby_vision.profile = Some(7);
    file.dolby_vision.level = Some(6);
    file.dolby_vision.bl_compat_id = Some(1);

    let convert = CopyVideoOptions::new(true, false)
        .with_dolby_vision_conversion(true)
        .with_parameter_set_promotion(true);
    let preserve = CopyVideoOptions::new(true, true).with_parameter_set_promotion(true);

    let converting = copy_video_args(&file, convert).join(" ");
    assert!(
        converting.contains("filter_units=remove_types=63"),
        "the enhancement layer must go: {converting}"
    );
    assert!(
        !converting.contains("62"),
        "the RPUs must stay — they are what the rewrite converts: {converting}"
    );
    assert!(converting.contains("extract_extradata"), "{converting}");

    // …and the two pipelines no longer render the same command line, so
    // the marker is no longer the only thing separating their indexes.
    assert_ne!(
        strip_plurx_markers(&copy_video_args(&file, convert)),
        copy_video_args(&file, preserve),
    );
}

/// A separate enhancement track reaches only a converting copy, after its
/// picture, and never the outputs that observe the picture's packets.
#[test]
fn only_a_converting_copy_carries_a_separate_enhancement_track() {
    let mut file = hevc_dv();
    file.dolby_vision.profile = Some(7);
    let copy = CopyVideoOptions::new(true, false).with_enhancement_track(Some(1));
    let run = ["-map", "0:1", "-bsf:v:1", "filter_units=pass_types=62"].map(str::to_owned);
    for plain in [
        copy,
        CopyVideoOptions::new(true, true).with_enhancement_track(Some(1)),
    ] {
        assert_eq!(
            copy_video_args(&file, plain),
            copy_video_args(&file, plain.with_enhancement_track(None))
        );
    }
    let convert = copy.with_dolby_vision_conversion(true);
    assert!(contains_run(&copy_video_args(&file, convert), &run));
    assert_ne!(
        crate::segplan::argv_fingerprint(&copy_video_args(&file, convert)),
        crate::segplan::argv_fingerprint(&copy_video_args(
            &file,
            convert.with_enhancement_track(None)
        )),
    );
    // Indexes of this recipe alone were sealed with an init contract no
    // generation serves, so only its index identity moved.
    let sealed_again = |options| {
        indexed_copy_video_args(&file, options)
            .iter()
            .any(|arg| arg == TWO_TRACK_SEAL_MARKER)
    };
    assert!(sealed_again(convert));
    assert!(!sealed_again(copy));
    assert!(!sealed_again(convert.with_enhancement_track(None)));
    let args = copy_pipe_args_with_index_and_packet_clock(
        &file,
        0.0,
        None,
        false,
        Pacing::unpaced(),
        convert,
        None,
        "pipe:6",
        "pipe:7",
    )
    .expect("clocked copy");
    let clock = args.iter().rposition(|arg| arg == "pipe:6").expect("index");
    assert!(contains_run(&args[..clock], &run));
    assert!(!contains_run(&args[clock..], &run));
}

/// Only MP4 seeks start the enhancement track at a keyframe before the picture.
/// Elsewhere the copy keeps what precedes that track's next keyframe.
#[test]
fn a_seeked_enhancement_track_keeps_what_precedes_its_keyframe() {
    let mut file = hevc_dv();
    file.dolby_vision.profile = Some(7);
    let convert = CopyVideoOptions::new(true, false).with_dolby_vision_conversion(true);
    let split = convert.with_enhancement_track(Some(1));
    let keeps = |file: &MediaFile, options| {
        copy_video_args(file, options)
            .iter()
            .any(|arg| arg.starts_with("-copyinkf"))
    };
    for (container, kept) in [
        (Some("mkv"), true),
        (Some("m2ts"), true),
        (None, true),
        (Some("mp4"), false),
        (Some("MP4"), false),
        (Some("mov"), false),
    ] {
        file.container = container.map(str::to_owned);
        assert_eq!(keeps(&file, split), kept, "{container:?}");
        assert!(!keeps(&file, convert), "{container:?}, one track");
    }
}

/// The production converting copy of a real split source: every picture gets
/// its own RPU, converts to Profile 8.1, and the served init is one picture
/// track with the record Cinema writes.
#[test]
#[ignore = "copies the file named by PLURX_TWO_TRACK_SOURCE with ffmpeg"]
fn a_real_split_source_converts_as_one_stream() {
    use crate::fmp4::{self, FragmentReader, Unit};
    let path = std::env::var("PLURX_TWO_TRACK_SOURCE").expect("PLURX_TWO_TRACK_SOURCE");
    let start = std::env::var("PLURX_TWO_TRACK_START").map_or(0.0, |at| at.parse().expect("start"));
    let probe = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-of",
            "json",
            "-show_format",
            "-show_streams",
            &path,
        ])
        .output()
        .expect("ffprobe");
    let result =
        crate::scan::probe::parse_probe_json(&serde_json::from_slice(&probe.stdout).expect("JSON"));
    let mut file = hevc_dv();
    file.path = path.into();
    file.hdr = result.hdr;
    file.hdr_format = result.hdr_format;
    file.dolby_vision = result.dolby_vision;
    assert!(crate::playback::dolby_vision_layers_are_split(&file));
    let video = CopyVideoOptions::from_probe(&file, result.raw_json.as_deref(), true, true)
        .with_dolby_vision_conversion(true);
    let mut args = copy_video_only_pipe_args(&file, start, Pacing::unpaced(), video);
    let output = args.len() - 1;
    args.splice(output..output, ["-t".to_owned(), "20".to_owned()]);
    let copy = std::process::Command::new("ffmpeg")
        .args(&args)
        .output()
        .expect("ffmpeg");
    assert!(
        copy.status.success(),
        "{}",
        String::from_utf8_lossy(&copy.stderr)
    );

    let mut reader = FragmentReader::new();
    reader.push(&copy.stdout);
    let Some(Unit::Init(mut init)) = reader.next_unit().expect("init") else {
        panic!("no init");
    };
    assert_eq!(init.tracks.len(), 1);
    let track = init.tracks[0].clone();
    let record = fmp4::DolbyVisionRecord::new(8, 6, false, true, true, 1).expect("record");
    assert!(fmp4::set_dolby_vision_record(&mut init, &record).expect("record"));
    fmp4::validate_hevc_decoder_configuration(&init).expect("decoder configuration");
    let (mut pictures, mut fragments, mut layers) = (0, 0, Vec::new());
    while let Some(unit) = reader.next_unit().expect("fragment") {
        let Unit::Fragment(mut fragment) = unit else {
            continue;
        };
        fragments += 1;
        fmp4::rewrite_video_samples(&mut fragment, &init.tracks, track.id, |sample| {
            let mut out = Vec::new();
            let converted =
                dvconvert::convert_length_prefixed(sample, track.nal_length_size, None, &mut out)
                    .expect("conversion");
            assert_eq!((converted.rpus, converted.source_profile), (1, Some(7)));
            layers.push(format!("{:?}", converted.enhancement_layer));
            pictures += 1;
            Ok(out)
        })
        .expect("rewrite");
    }
    layers.dedup();
    println!("{pictures} pictures converted in {fragments} fragments, {layers:?}");
    assert!(pictures > 0);
}

/// Seeking a real split source with sound: the joined copy has the fragments,
/// times and audio of the same copy taken without the enhancement track.
#[test]
#[ignore = "copies the file named by PLURX_TWO_TRACK_SOURCE with ffmpeg"]
fn a_real_split_source_seeks_like_its_base_picture() {
    use crate::fmp4::{FragmentReader, Unit};
    type Shape = Vec<Vec<(u32, u64, Vec<(u32, i64, u32)>, Vec<Vec<u8>>)>>;
    let path = std::env::var("PLURX_TWO_TRACK_SOURCE").expect("PLURX_TWO_TRACK_SOURCE");
    let starts = std::env::var("PLURX_TWO_TRACK_STARTS").unwrap_or_else(|_| "0".into());
    let mut file = hevc_dv();
    file.path = path.into();
    let shape = |start: f64, encode_audio: bool, enhancement: Option<u8>| -> Shape {
        let video = CopyVideoOptions::new(true, true)
            .with_dolby_vision_conversion(true)
            .with_enhancement_track(enhancement);
        let mut args = copy_pipe_args_with_dolby_vision(
            &file,
            start,
            Some(0),
            encode_audio,
            Pacing::unpaced(),
            video,
        );
        let output = args.len() - 1;
        args.splice(output..output, ["-t".to_owned(), "6".to_owned()]);
        let copy = std::process::Command::new("ffmpeg")
            .args(&args)
            .output()
            .expect("ffmpeg");
        assert!(
            copy.status.success(),
            "{}",
            String::from_utf8_lossy(&copy.stderr)
        );
        let mut reader = FragmentReader::new();
        reader.push(&copy.stdout);
        let (mut shape, mut video) = (Vec::new(), 0);
        while let Some(unit) = reader.next_unit().expect("unit") {
            match unit {
                Unit::Init(init) => {
                    assert_eq!(init.tracks.len(), 2);
                    video = init.tracks[0].id;
                }
                Unit::Fragment(fragment) => shape.push(
                    fragment
                        .tracks
                        .iter()
                        .map(|track| {
                            let (mut times, mut sound) = (Vec::new(), Vec::new());
                            for (sample, bytes) in fragment.samples_with_bytes(track.track_id) {
                                times.push((sample.duration, sample.cto, sample.flags));
                                if track.track_id != video {
                                    sound.push(bytes.expect("bytes").to_vec());
                                }
                            }
                            (track.track_id, track.base_decode_time, times, sound)
                        })
                        .collect(),
                ),
                _ => {}
            }
        }
        shape
    };
    let mut different = Vec::new();
    let starts = starts
        .split(',')
        .map(|at| at.parse::<f64>().expect("start"));
    for (start, encode) in starts.flat_map(|at| [(at, false), (at, true)]) {
        let plain = shape(start, encode, None);
        let joined = shape(start, encode, Some(1));
        assert!(plain.len() > 2);
        // The last fragments end wherever `-t` cut each copy.
        let whole = plain.len().min(joined.len()) - 1;
        for at in 0..whole {
            if plain[at] != joined[at] {
                let brief = |shape: &Shape| {
                    shape[at]
                        .iter()
                        .map(|(id, base, times, _)| {
                            (*id, *base, times.len(), times.first().copied())
                        })
                        .collect::<Vec<_>>()
                };
                println!(
                    "{start} fragment {at}: {:?} / {:?}",
                    brief(&plain),
                    brief(&joined)
                );
                different.push((start, encode));
                break;
            }
        }
        println!("{start} (encoded audio: {encode}): {whole} fragments compared");
    }
    assert!(different.is_empty(), "{different:?}");
}

/// A range copy of a real split source: its measured picture and its served
/// twin both carry the RPUs, agree in size and time, and keep the clock the
/// same copy has without the enhancement track.
#[test]
#[ignore = "copies the file named by PLURX_TWO_TRACK_SOURCE with ffmpeg"]
fn a_real_split_source_measures_as_its_served_copy() {
    use crate::fmp4::{FragmentReader, Unit, VideoOnlyFragment};
    use crate::segplan::observed_range::{ObservedRangeAssembler, ObservedUnit};
    use crate::segplan::{packet_clock::PacketClockParser, ranges::SourceTimestamp};
    type Row = (u64, u64, Vec<(u64, u32, i64)>);
    let path = std::env::var("PLURX_TWO_TRACK_SOURCE").expect("PLURX_TWO_TRACK_SOURCE");
    let starts = std::env::var("PLURX_TWO_TRACK_STARTS").unwrap_or_else(|_| "0".into());
    let mut file = hevc_dv();
    file.path = path.into();
    let directory = tempfile::tempdir().expect("scratch");
    let measured = |start: f64, enhancement: Option<u8>| -> Vec<Row> {
        let video = CopyVideoOptions::new(true, true)
            .with_dolby_vision_conversion(true)
            .with_enhancement_track(enhancement);
        let mut args = copy_pipe_args_with_index_and_packet_clock(
            &file,
            start,
            Some(0),
            false,
            Pacing::unpaced(),
            video,
            None,
            "pipe:6",
            "pipe:7",
        )
        .expect("range recipe");
        let output = |name: &str| directory.path().join(name).to_string_lossy().into_owned();
        for pipe in ["pipe:1", "pipe:6", "pipe:7"] {
            let at = args.iter().position(|arg| arg == pipe).expect("output");
            args[at] = output(&pipe[5..]);
            // `-copyts` counts the limit from the title's start.
            args.splice(at..at, ["-t".to_owned(), (start + 6.0).to_string()]);
        }
        args.insert(0, "-y".to_owned());
        let copy = std::process::Command::new("ffmpeg")
            .args(&args)
            .output()
            .expect("ffmpeg");
        let errors = String::from_utf8_lossy(&copy.stderr).into_owned();
        assert!(copy.status.success(), "{errors}");
        let read = |name: &str| std::fs::read(output(name)).expect("output");
        let (av, canonical, clock) = (read("1"), read("6"), read("7"));

        let mut lines = PacketClockParser::new();
        let first = std::str::from_utf8(&clock)
            .expect("text")
            .lines()
            .find_map(|line| lines.push_line(line).expect("clock line"))
            .expect("a packet");
        let origin = SourceTimestamp {
            dts: first.dts,
            time_base_num: first.time_base_num,
            time_base_den: first.time_base_den,
        };
        let mut reader = FragmentReader::new();
        reader.push(&av);
        let mut served = Vec::new();
        while let Some(unit) = reader.next_unit().expect("served") {
            if let Unit::Fragment(fragment) = unit {
                served.push(fragment);
            }
        }
        let mut assembler =
            ObservedRangeAssembler::new(origin, 0, 4096, 1 << 30).expect("assembler");
        let (mut media, mut packets, mut rows, mut id) = (0, 0, Vec::new(), 0);
        while media < canonical.len() || packets < clock.len() {
            let fed = [
                assembler.feed_media(&canonical[media..(media + 65_536).min(canonical.len())]),
                assembler.feed_clock(&clock[packets..(packets + 512).min(clock.len())]),
            ];
            for (at, fed) in fed.into_iter().enumerate() {
                let fed =
                    fed.unwrap_or_else(|error| panic!("{start} row {}: {error:?}", rows.len()));
                *[&mut media, &mut packets][at] += fed.consumed;
                match fed.event {
                    Some(ObservedUnit::Init(init)) => id = init.tracks[0].id,
                    Some(ObservedUnit::Fragment { fragment, clock }) => {
                        let twin = &served[rows.len()];
                        let view = VideoOnlyFragment::from(&fragment);
                        let samples: Vec<_> = view
                            .fragment()
                            .samples_with_bytes(id)
                            .into_iter()
                            .enumerate()
                            .map(|(at, (sample, _))| {
                                (
                                    view.sample_size(at, sample.size),
                                    sample.duration,
                                    sample.cto,
                                )
                            })
                            .collect();
                        let theirs: Vec<_> = twin
                            .samples_with_bytes(id)
                            .into_iter()
                            .map(|(s, _)| (u64::from(s.size), s.duration, s.cto))
                            .collect();
                        assert_eq!(samples, theirs, "{start} row {}", rows.len());
                        rows.push((clock.canonical_dts, clock.duration, samples));
                    }
                    None => {}
                }
            }
        }
        assembler.mark_media_eof().expect("media end");
        assembler.mark_clock_eof().expect("clock end");
        rows
    };
    for start in starts
        .split(',')
        .map(|at| at.parse::<f64>().expect("start"))
    {
        let (plain, joined) = (measured(start, None), measured(start, Some(1)));
        let whole = plain.len().min(joined.len()) - 1;
        assert!(whole > 2);
        for (at, (plain, joined)) in plain.iter().zip(&joined).take(whole).enumerate() {
            assert_eq!((plain.0, plain.1), (joined.0, joined.1), "{start} row {at}");
            assert_eq!(plain.2.len(), joined.2.len(), "{start} row {at}");
            for (plain, joined) in plain.2.iter().zip(&joined.2) {
                assert!(joined.0 > plain.0 && (joined.1, joined.2) == (plain.1, plain.2));
            }
        }
        println!("{start}: {whole} measured rows equal");
    }
}

/// A converted stream gets its own fragment index.
///
/// Its bytes differ from both the stripped and the preserved copy, so its
/// segment boundaries do too. Sharing an identity with either would hand a
/// client a playlist whose cut points describe different media.
#[test]
fn a_converted_copy_has_its_own_fragment_index_identity() {
    let file = hevc_dv();
    let fingerprint = |options| crate::segplan::argv_fingerprint(&copy_video_args(&file, options));

    let stripped = fingerprint(CopyVideoOptions::new(true, false));
    let preserved = fingerprint(CopyVideoOptions::new(true, true));
    let converted =
        fingerprint(CopyVideoOptions::new(true, false).with_dolby_vision_conversion(true));

    assert_ne!(converted, stripped);
    assert_ne!(
        converted, preserved,
        "the conversion rewrites every RPU, so it is not the preserved copy"
    );
}

fn contains_run(haystack: &[String], needle: &[String]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    (0..=haystack.len() - needle.len()).any(|i| &haystack[i..i + needle.len()] == needle)
}

/// The one-identity argv, frozen. `pipeline_digest_for_transform` hashes
/// the live builder's output into every cluster cache key, so a drift here
/// would re-key every index on the fleet. It moved once on purpose: the
/// HEVC proof's revision 2 dropped `trace_headers` from it.
fn frozen_copy_index_pipe_args_with_input(
    source: &MediaFile,
    input: &str,
    video: CopyVideoOptions,
) -> Vec<String> {
    let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
    args.push("-i".into());
    args.push(input.to_owned());
    args.push("-map_chapters".into());
    args.push("-1".into());
    args.push("-map".into());
    args.push("0:v:0?".into());
    args.push("-an".into());
    args.push("-sn".into());
    args.extend(strip_plurx_markers(&copy_video_args(source, video)));
    args.extend(
        [
            "-avoid_negative_ts",
            "make_zero",
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof+delay_moov",
            "-use_editlist",
            "0",
            "-f",
            "mp4",
            "pipe:1",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    if matches!(source.video_codec.as_deref(), Some("hevc" | "h265")) {
        args[2] = "info".to_owned();
    }
    args
}

fn every_copy_option() -> Vec<CopyVideoOptions> {
    let mut options = Vec::new();
    for bits in 0..32_u8 {
        options.push(
            CopyVideoOptions::new(bits & 1 != 0, bits & 2 != 0)
                .with_parameter_set_promotion(bits & 4 != 0)
                .with_dolby_vision_conversion(bits & 8 != 0)
                .with_parameter_set_retention(bits & 16 != 0),
        );
    }
    options
}

fn index_fixture_files() -> Vec<MediaFile> {
    let mut files = Vec::new();
    for (hdr, profile, codec) in [
        (Some("dolby_vision"), Some(5), "hevc"),
        (Some("dolby_vision"), Some(7), "hevc"),
        (Some("dolby_vision"), Some(8), "hevc"),
        (Some("hdr10"), None, "hevc"),
        (None, None, "hevc"),
        (None, None, "h264"),
    ] {
        let mut file = hevc_dv();
        file.hdr = hdr.map(str::to_owned);
        file.hdr_format = profile.map(|profile| format!("Profile {profile}"));
        file.dolby_vision.profile = profile;
        file.video_codec = Some(codec.to_owned());
        files.push(file);
    }
    files
}

#[test]
fn the_one_identity_index_argv_is_unchanged_by_the_shared_builder() {
    for file in index_fixture_files() {
        for video in every_copy_option() {
            assert_eq!(
                copy_index_pipe_args_with_input(&file, "/dev/fd/3", video),
                frozen_copy_index_pipe_args_with_input(&file, "/dev/fd/3", video),
                "{:?} {video:?}",
                file.hdr
            );
            assert_eq!(
                copy_index_pipe_args(&file, video),
                frozen_copy_index_pipe_args_with_input(&file, &file.path.to_string_lossy(), video),
            );
        }
    }
}

#[test]
fn a_shared_index_pass_is_one_input_then_each_identitys_own_block() {
    for file in index_fixture_files() {
        let options = every_copy_option();
        for pair in options.windows(3) {
            let shared = copy_index_shared_args_with_input(&file, "/dev/fd/3", pair);
            let lead = frozen_copy_index_pipe_args_with_input(&file, "/dev/fd/3", pair[0]);
            // The lead is today's whole argv, byte for byte.
            assert_eq!(shared[..lead.len()], lead[..]);
            // Each sibling is its own one-identity block after `-i`, with
            // its own pipe.
            let mut at = lead.len();
            for (n, video) in pair.iter().enumerate().skip(1) {
                let alone = frozen_copy_index_pipe_args_with_input(&file, "/dev/fd/3", *video);
                let input = alone.iter().position(|arg| arg == "-i").expect("-i") + 2;
                let mut block: Vec<String> = alone[input..].to_vec();
                *block.last_mut().expect("url") = format!("pipe:{}", 3 + n);
                assert_eq!(shared[at..at + block.len()], block[..], "{video:?}");
                at += block.len();
            }
            assert_eq!(at, shared.len());
            assert!(
                !shared.iter().any(|arg| arg.contains("trace_headers")),
                "the proof reads the source tap, never a trace"
            );
            assert_eq!(shared.iter().filter(|arg| *arg == "-i").count(), 1);
        }
    }
}

/// The HEVC index pass must not carry `-xerror`: FFmpeg's global flag turns
/// the mp4 muxer's correctable `Non-monotonic DTS` at a reordered head into
/// a fatal exit, which left 262 fleet titles unindexable while rolling copy
/// (no `-xerror`) played them. What the header proof must refuse is refused
/// by `hevc_configuration::Scan` reading the pass's own source tap, which
/// this test runs with the real argv; nothing in it reads the proof from
/// stderr.
#[test]
fn the_hevc_index_pass_survives_a_correctable_dts_head_and_still_proves_the_tap() {
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir().expect("fixture dir");
    let base = dir.path().join("base.mkv");
    let head = dir.path().join("reordered-head.mkv");
    let ffmpeg = |args: &[&str]| {
        let out = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(args)
            .output()
            .expect("ffmpeg must be installed to run this test");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=25",
        "-t",
        "3",
        "-c:v",
        "libx265",
        "-x265-params",
        "bframes=4:keyint=50:log-level=error",
        "-pix_fmt",
        "yuv420p",
        base.to_str().expect("UTF-8 base fixture path"),
    ]);
    // The first packet is stamped after its successors: a head that the mp4
    // muxer corrects when asked to and aborts on only under `-xerror`.
    ffmpeg(&[
        "-i",
        base.to_str().expect("UTF-8 base fixture path"),
        "-c",
        "copy",
        "-bsf:v",
        "setts=pts=if(eq(PTS\\,0)\\,2000\\,PTS)",
        head.to_str().expect("UTF-8 corrected-head fixture path"),
    ]);

    let mut source = hevc_dv();
    source.hdr = None;
    source.hdr_format = None;
    source.video_profile = Some("Main".into());
    source.bit_depth = Some(8);
    let tap = dir.path().join("tap.mp4");
    let mut argv = copy_index_pipe_args_with_input(
        &source,
        head.to_str().expect("UTF-8 corrected-head fixture path"),
        CopyVideoOptions::new(false, false),
    );
    assert!(!argv.iter().any(|arg| arg == "-xerror"), "{argv:?}");
    let index_argv = argv.clone();
    argv.extend(hevc_source_tap_args(
        tap.to_str().expect("UTF-8 tap fixture path"),
    ));

    let run = |argv: &[String]| {
        Command::new("ffmpeg")
            .args(argv)
            .stdout(Stdio::null())
            .output()
            .expect("ffmpeg")
    };
    let out = run(&argv);
    assert!(
        out.status.success(),
        "index pass must survive the corrected head: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut faults = crate::hevc_configuration::SourceFaults::default();
    faults.feed(&out.stderr);
    assert_eq!(
        faults.fault(),
        None,
        "a correctable DTS head is not a damaged source: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut reader = crate::fmp4::FragmentReader::new();
    reader.push(&std::fs::read(&tap).expect("tap written"));
    let mut scan = crate::hevc_configuration::Scan::for_copy(false);
    let mut track = 0;
    while let Some(unit) = reader.next_unit().expect("tap parses") {
        match unit {
            crate::fmp4::Unit::Init(init) => {
                track = init.video().expect("tap video").id;
                scan.configuration_record(
                    crate::fmp4::hevc_configuration_record(&init)
                        .expect("one hvcC")
                        .expect("hvcC"),
                );
            }
            crate::fmp4::Unit::Fragment(fragment) => {
                for (_, bytes) in fragment.samples_with_bytes(track) {
                    scan.packet(bytes.expect("sample inside mdat"));
                }
            }
            crate::fmp4::Unit::Trailer => {}
        }
    }
    let proof = scan.finish("source".into(), 0);
    assert_eq!(proof.refusal, None);
    assert_eq!(proof.slices, 75, "every picture of the 3 s, 25 fps source");
    assert!(
        proof.permits("source"),
        "a clean source must still be proven"
    );

    // Control: the old argv aborts on this very file. Only the index
    // outputs: rerunning the tap onto the file the first run wrote would
    // stop at FFmpeg's overwrite prompt, which FFmpeg 8 answers with exit 0.
    let mut strict = index_argv;
    strict.insert(3, "-xerror".into());
    assert!(!run(&strict).status.success(), "fixture must trip -xerror");
}

#[test]
fn index_pipe_allows_timestamp_repair_and_keeps_the_damaged_read_scan() {
    for codec in ["hevc", "h265"] {
        let mut file = hevc_dv();
        file.video_codec = Some(codec.to_owned());
        for video in every_copy_option() {
            let args = copy_index_pipe_args(&file, video);
            assert!(
                !args.iter().any(|arg| arg == "-xerror"),
                "the muxer must be able to correct a reordered DTS head: {args:?}"
            );
            assert!(
                !args.iter().any(|arg| arg.contains("trace_headers")),
                "the HEVC proof reads the source tap: {args:?}"
            );
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == "-loglevel" && pair[1] == "info"),
                "the damaged-read scan keeps its log level: {args:?}"
            );
        }
    }
}

#[test]
fn playback_measurement_shares_one_input_and_preserves_both_output_recipes() {
    for codec in ["hevc", "h264"] {
        for preserve in [false, true] {
            for start_seconds in [0.0, 5_400.0] {
                let mut file = hevc_dv();
                file.video_codec = Some(codec.into());
                let video = CopyVideoOptions::new(false, preserve);
                let mut playback = copy_pipe_args_with_audio_delivery(
                    &file,
                    start_seconds,
                    None,
                    true,
                    Pacing::unpaced(),
                    video,
                    None,
                );
                let measured = copy_pipe_args_with_index_measurement(
                    &file,
                    start_seconds,
                    None,
                    true,
                    Pacing::unpaced(),
                    video,
                    None,
                    "pipe:4",
                )
                .expect("one input and explicit measurement descriptor");
                if codec == "hevc" {
                    let level = playback
                        .iter()
                        .position(|arg| arg == "-loglevel")
                        .expect("playback loglevel");
                    playback[level + 1] = "info".into();
                }
                assert_eq!(&measured[..playback.len()], playback.as_slice());
                let measurement = &measured[playback.len()..];
                assert_eq!(measurement, copy_index_output_args(&file, video, "pipe:4"));
                assert_eq!(
                    measured.iter().filter(|arg| arg.as_str() == "-i").count(),
                    1
                );
                assert!(!measurement.contains(&"-i".to_owned()));
                assert!(measurement.contains(&"-an".to_owned()));
                // The live copy inspects its HEVC from a source tap, never
                // from the log its other outputs' muxers also write.
                assert!(!measured.iter().any(|arg| arg.contains("trace_headers")));
                let index = copy_index_output_args(&file, video, "pipe:1");
                assert_eq!(
                    &index[index.len() - 9..index.len() - 1],
                    &playback[playback.len() - 9..playback.len() - 1]
                );
            }
        }
    }
}

#[test]
fn playback_measurement_refuses_non_pipe_outputs_and_keeps_legacy_offset_inputs() {
    let mut file = hevc_dv();
    let video = CopyVideoOptions::new(false, false);
    for url in [
        "pipe:0",
        "pipe:1",
        "pipe:2",
        "pipe:-3",
        "pipe:",
        "pipe:2147483648",
        "/output.mp4",
    ] {
        assert!(copy_pipe_args_with_index_measurement(
            &file,
            0.0,
            None,
            false,
            Pacing::unpaced(),
            video,
            None,
            url,
        )
        .is_err());
    }
    file.audio_offset_ms = 500;
    file.audio_streams.push(crate::domain::AudioStream {
        index: 0,
        codec: "aac".into(),
        channels: Some(2),
        ..Default::default()
    });
    let production =
        copy_pipe_args_with_audio_delivery(&file, 0.0, None, false, Pacing::unpaced(), video, None);
    assert_eq!(
        production.iter().filter(|arg| arg.as_str() == "-i").count(),
        2
    );
    let measured = copy_pipe_args_with_index_measurement(
        &file,
        0.0,
        None,
        false,
        Pacing::unpaced(),
        video,
        None,
        "pipe:4",
    )
    .expect("copied audio offset uses the measured one-input recipe");
    assert_eq!(
        measured.iter().filter(|arg| arg.as_str() == "-i").count(),
        1
    );
    assert!(!production.iter().any(|arg| arg.contains("setts=")));
    assert!(production
        .windows(2)
        .any(|pair| pair == ["-itsoffset", "0.500"]));
    assert!(production.windows(2).any(|pair| pair == ["-map", "1:a:0?"]));
}

#[test]
fn exact_packet_clock_is_scoped_to_a_third_output_on_the_same_input() {
    for codec in ["hevc", "h264"] {
        let mut file = hevc_dv();
        file.video_codec = Some(codec.into());
        let video = CopyVideoOptions::new(false, true);
        let measured = copy_pipe_args_with_index_measurement(
            &file,
            5400.0,
            None,
            true,
            Pacing::unpaced(),
            video,
            None,
            "pipe:4",
        )
        .expect("production and canonical measurement");
        let clocked = copy_pipe_args_with_index_and_packet_clock(
            &file,
            5400.0,
            None,
            true,
            Pacing::unpaced(),
            video,
            None,
            "pipe:4",
            "pipe:5",
        )
        .expect("distinct inherited outputs");
        assert_eq!(clocked.first().map(String::as_str), Some("-copyts"));
        let input_end = measured.iter().position(|arg| arg == "-i").expect("input") + 2;
        assert_eq!(&clocked[1..input_end + 1], &measured[..input_end]);
        assert_eq!(clocked.iter().filter(|arg| arg.as_str() == "-i").count(), 1);
        let mut start = 1;
        for output in ["pipe:1", "pipe:4"] {
            let end = clocked
                .iter()
                .position(|arg| arg == output)
                .expect("MP4 output");
            let block = &clocked[start..end];
            assert!(block
                .windows(2)
                .any(|pair| pair == ["-avoid_negative_ts", "make_non_negative"]));
            assert!(block.windows(2).any(|pair| pair[0] == "-movflags"
                && pair[1].split('+').any(|flag| flag == "frag_discont")));
            assert!(block.windows(2).any(|pair| pair == ["-use_editlist", "0"]));
            assert!(!block.contains(&"make_zero".into()));
            start = end + 1;
        }
        let clock = &clocked[start..];
        assert!(contains_run(
            clock,
            &strip_plurx_markers(&copy_video_args(&file, video))
        ));
        assert!(!clock.iter().any(|arg| arg.contains("trace_headers")));
        assert!(!clock.contains(&"make_zero".to_owned()));
        assert!(contains_run(
            clock,
            &["-avoid_negative_ts".into(), "disabled".into()]
        ));
        assert!(clock.ends_with(&["-f".into(), "framecrc".into(), "pipe:5".into()]));
        assert_eq!(
            measured
                .iter()
                .filter(|arg| arg.as_str() == "make_zero")
                .count(),
            2
        );
    }
}

/// Regression (Countdown, file 1421, restarted at 18.493 s): Matroska stores
/// no decode times, so FFmpeg synthesizes them after every input start and
/// rounds each into its output's own time base. The MP4 track is 1/16000;
/// a 1/1000 clock read 16016 ms where the MP4 wrote 256259 ticks, and no
/// sample of the first fragment could be associated (`copy_clock_unknown`).
/// The clock output, and only it, is retimed to the MP4 track's timescale.
#[test]
fn the_packet_clock_is_written_in_the_mp4_tracks_own_timescale() {
    let probe = |time_base: &str| {
        format!(
            r#"{{"streams":[{{"codec_type":"audio","time_base":"1/48000"}},{{"codec_type":"video","time_base":"{time_base}"}},{{"codec_type":"video","time_base":"1/90000","disposition":{{"attached_pic":1}}}}]}}"#
        )
    };
    for (time_base, timescale) in [
        ("1/1000", Some(16000)),
        ("1/90000", Some(90000)),
        ("1/24000", Some(24000)),
        ("1001/24000", Some(24000)),
        ("1/25", Some(12800)),
        ("0/1000", None),
        ("1/0", None),
    ] {
        assert_eq!(
            copy_mp4_video_timescale(Some(&probe(time_base))),
            timescale,
            "{time_base}"
        );
    }
    // `-map 0:v:0` takes the first video stream, a cover picture included.
    assert_eq!(
        copy_mp4_video_timescale(Some(
            r#"{"streams":[{"codec_type":"video","time_base":"1/90000","disposition":{"attached_pic":1}},{"codec_type":"video","time_base":"1/1000"}]}"#
        )),
        Some(90000)
    );
    assert_eq!(copy_mp4_video_timescale(None), None);
    assert_eq!(copy_mp4_video_timescale(Some("{}")), None);

    let mut file = hevc_dv();
    file.hdr = None;
    file.hdr_format = None;
    for (codec, probe) in [("hevc", probe("1/1000")), ("h264", probe("1/1000"))] {
        file.video_codec = Some(codec.into());
        let video = CopyVideoOptions::from_probe(&file, Some(&probe), false, false);
        assert_eq!(video.packet_clock_timescale(), Some(16000));
        let args = copy_pipe_args_with_index_and_packet_clock(
            &file,
            18.493,
            None,
            false,
            Pacing::unpaced(),
            video,
            None,
            "pipe:6",
            "pipe:7",
        )
        .expect("clocked recipe");
        let measurement = args
            .iter()
            .position(|arg| arg == "pipe:6")
            .expect("canonical");
        assert!(
            !args[..measurement].iter().any(|arg| arg.contains("setts")),
            "the served and canonical MP4 outputs keep their bytes: {args:?}"
        );
        let clock = &args[measurement + 1..];
        let filters = clock
            .iter()
            .rposition(|arg| arg == "-bsf:v")
            .map(|at| clock[at + 1].as_str())
            .expect("the clock carries a filter chain");
        assert!(
            filters.ends_with(",setts=time_base=1/16000:pts=PTS:dts=DTS")
                || filters == "setts=time_base=1/16000:pts=PTS:dts=DTS",
            "{filters}"
        );
        assert_eq!(clock.iter().filter(|arg| *arg == "-bsf:v").count(), 1);
        // The fragment-index identity is the video args, which do not move.
        assert!(!copy_video_args(&file, video)
            .iter()
            .any(|arg| arg.contains("setts")));
        assert_eq!(
            copy_video_args(&file, video),
            copy_video_args(&file, video.with_packet_clock_timescale(None))
        );
    }
}

/// The real child of the clocked recipe, at the head and after a seek, over
/// a reordered H.264 Matroska whose format starts before its video (an audio
/// lead, as AAC priming leaves it). Every fragment the canonical MP4 writes
/// associates with the packet clock through the production assembler, the
/// clock declares the MP4 track's timescale, and a fragment observed after
/// the seek lands on the same title ticks as at the head. Run on the FFmpeg
/// on PATH (the packaged Jellyfin 8 in CI and on the lab).
#[test]
fn the_real_clocked_child_associates_every_fragment_at_the_head_and_after_a_seek() {
    use crate::segplan::observed_range::{ObservedRangeAssembler, ObservedUnit};
    use crate::segplan::ranges::SourceTimestamp;
    use std::process::{Command, Stdio};

    crate::testfixtures::require_ffmpeg();
    let dir = tempfile::tempdir().expect("fixture dir");
    let source = dir.path().join("audio-lead.mkv");
    let base = crate::testfixtures::source("h264");
    let base = base.to_str().expect("UTF-8 fixture path");
    let out = Command::new(crate::testfixtures::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i", base])
        .args(["-itsoffset", "-0.021", "-i", base])
        .args(["-map", "0:v", "-map", "1:a", "-c", "copy"])
        .args(["-avoid_negative_ts", "disabled", "-f", "matroska"])
        .arg(&source)
        .output()
        .expect("ffmpeg");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let probe = Command::new(crate::testfixtures::ffprobe())
        .args([
            "-v",
            "error",
            "-show_streams",
            "-show_format",
            "-of",
            "json",
        ])
        .arg(&source)
        .output()
        .expect("ffprobe");
    let probe = String::from_utf8(probe.stdout).expect("UTF-8 probe");
    let document: serde_json::Value = serde_json::from_str(&probe).expect("probe JSON");
    let start: f64 = document["format"]["start_time"]
        .as_str()
        .and_then(|start| start.parse().ok())
        .expect("format start");
    assert!(
        start < 0.0,
        "the fixture's format starts before its video: {start}"
    );

    let mut file = hevc_dv();
    file.path = source.clone();
    file.hdr = None;
    file.hdr_format = None;
    file.video_codec = Some("h264".into());
    file.video_profile = Some("High".into());
    file.bit_depth = Some(8);
    file.audio_streams.clear();
    let video = CopyVideoOptions::from_probe(&file, Some(&probe), false, false);

    // (canonical dts, duration) of every fragment, as the assembler associates it.
    let observe = |start_seconds: f64, origin: Option<SourceTimestamp>| {
        let canonical = dir.path().join(format!("canonical-{start_seconds}.mp4"));
        let clock = dir.path().join(format!("clock-{start_seconds}.crc"));
        let args = copy_pipe_args_with_index_and_packet_clock(
            &file,
            start_seconds,
            None,
            false,
            Pacing::unpaced(),
            video,
            None,
            "pipe:6",
            "pipe:7",
        )
        .expect("clocked recipe");
        let args: Vec<String> = args
            .into_iter()
            .map(|arg| match arg.as_str() {
                "pipe:6" => canonical.to_str().expect("UTF-8").to_owned(),
                "pipe:7" => clock.to_str().expect("UTF-8").to_owned(),
                _ => arg,
            })
            .collect();
        let out = Command::new(crate::testfixtures::ffmpeg())
            .args(&args)
            .stdout(Stdio::null())
            .output()
            .expect("ffmpeg");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let media = std::fs::read(&canonical).expect("canonical MP4");
        let clocks = std::fs::read(&clock).expect("packet clock");
        let text = String::from_utf8_lossy(&clocks);
        let declared = text
            .lines()
            .find_map(|line| line.strip_prefix("#tb 0: "))
            .expect("the clock declares its time base");
        assert_eq!(
            declared, "1/16000",
            "the clock is in the MP4 track's timescale"
        );
        // The whole title's origin is the first packet the head's clock reads.
        let origin = origin.unwrap_or_else(|| {
            let first = text
                .lines()
                .find(|line| line.starts_with("0,"))
                .expect("a clock packet");
            let dts = first.split(',').nth(1).expect("dts").trim();
            SourceTimestamp {
                dts: dts.parse().expect("integer dts"),
                time_base_num: 1,
                time_base_den: 16000,
            }
        });
        let mut assembler = ObservedRangeAssembler::new(origin, 0, 4096, media.len() + 16)
            .expect("bounded assembler");
        let (mut m, mut c, mut rows) = (0, 0, Vec::new());
        while m < media.len() || c < clocks.len() {
            let before = (m, c);
            let progress = assembler
                .feed_media(&media[m..])
                .unwrap_or_else(|error| panic!("start {start_seconds}: media at {m}: {error:?}"));
            m += progress.consumed;
            if let Some(ObservedUnit::Fragment { clock, .. }) = progress.event {
                rows.push((clock.canonical_dts, clock.duration));
            }
            let progress = assembler.feed_clock(&clocks[c..]).unwrap_or_else(|error| {
                panic!(
                    "start {start_seconds}: clock at {c}, {} fragments in: {error:?}",
                    rows.len()
                )
            });
            c += progress.consumed;
            if let Some(ObservedUnit::Fragment { clock, .. }) = progress.event {
                rows.push((clock.canonical_dts, clock.duration));
            }
            if (m, c) == before {
                break;
            }
        }
        assembler.mark_media_eof().expect("media ends at a box");
        assembler.mark_clock_eof().expect("clock ends at a record");
        assert_eq!(assembler.finish(), Ok(()), "start {start_seconds}");
        (origin, rows)
    };

    let (origin, head) = observe(0.0, None);
    assert!(head.len() > 2, "{head:?}");
    let (_, seeked) = observe(5.3, Some(origin));
    assert!(!seeked.is_empty());
    // The head writes the whole title. A seek opens on an open-GOP keyframe
    // whose leading pictures it cannot decode, so its first row may start
    // later but ends where the head's does; every later row is the head's.
    let end = |&(dts, duration): &(u64, u64)| dts + duration;
    assert!(
        head.iter().any(|row| end(row) == end(&seeked[0])),
        "seeked {:?} ends off the head's {head:?}",
        seeked[0]
    );
    for row in &seeked[1..seeked.len() - 1] {
        assert!(
            head.contains(row),
            "seeked {row:?} not in the head's {head:?}"
        );
    }
}

#[test]
fn packet_clock_refuses_aliased_or_non_inherited_output_descriptors() {
    let file = hevc_dv();
    for clock in [
        "pipe:4",
        "pipe:04",
        "pipe:1",
        "pipe:2",
        "pipe:-5",
        "clock.txt",
        "pipe:2147483648",
    ] {
        assert!(
            copy_pipe_args_with_index_and_packet_clock(
                &file,
                0.0,
                None,
                true,
                Pacing::unpaced(),
                CopyVideoOptions::new(false, false),
                None,
                "pipe:4",
                clock,
            )
            .is_err(),
            "{clock}"
        );
    }
}

#[test]
fn measured_copy_audio_offset_shifts_pts_and_dts_only_on_production_output() {
    let mut file = hevc_dv();
    file.audio_streams.push(crate::domain::AudioStream {
        index: 2,
        codec: "aac".into(),
        channels: Some(2),
        ..Default::default()
    });
    let video = CopyVideoOptions::new(false, false);
    for (offset, expected) in [
        (500, "setts=pts='if(eq(PTS,NOPTS),NOPTS,PTS+(500)/(1000*TB))':dts='if(eq(DTS,NOPTS),NOPTS,DTS+(500)/(1000*TB))'"),
        (-250, "setts=pts='if(eq(PTS,NOPTS),NOPTS,PTS+(-250)/(1000*TB))':dts='if(eq(DTS,NOPTS),NOPTS,DTS+(-250)/(1000*TB))'"),
    ] {
        file.audio_offset_ms = offset;
        let args = copy_pipe_args_with_index_and_packet_clock(
            &file, 5_400.0, Some(2), false, Pacing::unpaced(), video, None, "pipe:4", "pipe:5",
        ).expect("one-input offset with canonical measurement and clocks");
        assert_eq!(args.iter().filter(|arg| arg.as_str() == "-i").count(), 1);
        assert!(!args.contains(&"-itsoffset".into()));
        assert!(args.windows(2).any(|pair| pair == ["-map", "0:a:2?"]));
        let playback_end = args.iter().position(|arg| arg == "pipe:1").expect("production output");
        assert!(args[..playback_end].windows(2).any(|pair| pair == ["-bsf:a", expected]));
        assert!(!args[playback_end + 1..].contains(&"-bsf:a".into()));
        assert!(!args.contains(&"-af".into()));
        assert!(args.windows(2).any(|pair| pair == ["-ss", "5400.000"]));
    }
}

#[test]
fn measured_audio_offset_keeps_encode_filters_and_omits_packet_filter_without_copied_audio() {
    let mut file = hevc_dv();
    file.audio_offset_ms = -250;
    let video = CopyVideoOptions::new(false, false);
    // No source audio: an offset does not manufacture an audio packet filter.
    file.audio_streams.clear();
    let absent = copy_pipe_args_with_index_measurement(
        &file,
        0.0,
        None,
        false,
        Pacing::unpaced(),
        video,
        None,
        "pipe:4",
    )
    .expect("no source audio");
    assert!(!absent.contains(&"-bsf:a".into()));
    file.audio_streams.push(crate::domain::AudioStream {
        index: 0,
        codec: "aac".into(),
        channels: Some(2),
        ..Default::default()
    });
    let encoded = copy_pipe_args_with_index_measurement(
        &file,
        0.0,
        None,
        true,
        Pacing::unpaced(),
        video,
        None,
        "pipe:4",
    )
    .expect("encoded audio keeps its frame filter");
    assert!(encoded
        .windows(2)
        .any(|pair| pair == ["-af", "atrim=start=0.250,asetpts=PTS-STARTPTS"]));
    assert!(!encoded.contains(&"-bsf:a".into()));
    let silent = crate::playback::audio::AudioDelivery {
        source_index: None,
        action: crate::playback::audio::AudioAction::None,
        downmix: None,
        reason: "fixture".into(),
    };
    let silent_args = copy_pipe_args_with_index_measurement(
        &file,
        0.0,
        None,
        false,
        Pacing::unpaced(),
        video,
        Some(&silent),
        "pipe:4",
    )
    .expect("explicit no-audio delivery");
    assert!(!silent_args.contains(&"-bsf:a".into()));
    assert_eq!(
        silent_args
            .iter()
            .filter(|arg| arg.as_str() == "-i")
            .count(),
        1
    );
}

#[test]
fn measured_offset_uses_resolved_audio_delivery_instead_of_legacy_encode_hint() {
    use crate::playback::audio::{AudioAction, AudioDelivery};
    let mut file = hevc_dv();
    file.audio_offset_ms = -250;
    file.audio_streams.push(crate::domain::AudioStream {
        index: 0,
        codec: "aac".into(),
        channels: Some(2),
        ..Default::default()
    });
    let video = CopyVideoOptions::new(false, false);
    let copied = AudioDelivery {
        source_index: None,
        action: AudioAction::Copy {
            codec: "aac".into(),
            channels: 2,
        },
        downmix: None,
        reason: "resolved copy overrides legacy encode hint".into(),
    };
    let copied_args = copy_pipe_args_with_index_measurement(
        &file,
        0.0,
        None,
        true,
        Pacing::unpaced(),
        video,
        Some(&copied),
        "pipe:4",
    )
    .expect("resolved packet copy");
    assert!(copied_args.contains(&"-bsf:a".into()));
    assert!(!copied_args.contains(&"-af".into()));
    let encoded = AudioDelivery {
        source_index: None,
        action: AudioAction::Encode {
            codec: "aac".into(),
            channels: 2,
            layout: None,
            bitrate_kbps: 256,
            sample_rate: 48_000,
        },
        downmix: None,
        reason: "resolved encode overrides legacy copy hint".into(),
    };
    let encoded_args = copy_pipe_args_with_index_measurement(
        &file,
        0.0,
        None,
        false,
        Pacing::unpaced(),
        video,
        Some(&encoded),
        "pipe:4",
    )
    .expect("resolved audio encode");
    assert!(encoded_args
        .windows(2)
        .any(|pair| pair == ["-af", "atrim=start=0.250,asetpts=PTS-STARTPTS"]));
    assert!(!encoded_args.contains(&"-bsf:a".into()));
}

#[test]
fn picture_clock_keeps_existing_av_output_and_bounds_only_the_observation() {
    let file = hevc_dv();
    let video = CopyVideoOptions::from_probe(&file, None, false, false);
    let plain = copy_pipe_args_with_audio_delivery(
        &file,
        592.252,
        None,
        true,
        Pacing::unpaced(),
        video,
        None,
    );
    let measured = |url| {
        copy_pipe_args_with_picture_clock(
            &file,
            592.252,
            None,
            true,
            Pacing::unpaced(),
            video,
            None,
            url,
            std::num::NonZeroUsize::new(64).expect("bounded prefix"),
        )
    };
    let args = measured("pipe:7").expect("one-input picture clock");
    assert_eq!(args[0], "-copyts");
    assert_eq!(&args[1..=plain.len()], &plain);
    assert_eq!(args.iter().filter(|arg| arg.as_str() == "-i").count(), 1);
    assert_eq!(
        &args[args.len() - 7..],
        &[
            "-f",
            "framehash",
            "-hash",
            "sha256",
            "-frames:v",
            "64",
            "pipe:7"
        ]
    );
    assert!(measured("pipe:1").is_err());
    assert!(measured("movie.mp4").is_err());
}

#[test]
fn head_census_limits_every_output_without_changing_unbounded_measurement() {
    let file = hevc_dv();
    let video = CopyVideoOptions::from_probe(&file, None, false, false);
    let full = copy_pipe_args_with_index_and_packet_clock(
        &file,
        0.0,
        None,
        false,
        Pacing::unpaced(),
        video,
        None,
        "pipe:6",
        "pipe:7",
    )
    .expect("measured recipe");
    let mut head = copy_head_census_args(&file, video, "pipe:6", "pipe:7").expect("head recipe");
    assert_eq!(head.iter().filter(|arg| arg.as_str() == "-i").count(), 1);
    assert_eq!(
        head.iter()
            .filter(|arg| arg.as_str() == "-frames:v")
            .count(),
        3
    );
    for output in ["pipe:1", "pipe:6", "pipe:7"] {
        let position = head.iter().rposition(|arg| arg == output).expect("output");
        assert_eq!(&head[position - 2..position], &["-frames:v", "1"]);
    }
    let av = head
        .iter()
        .position(|arg| arg == "pipe:1")
        .expect("AV output");
    assert_eq!(head.remove(av - 3), "-an");
    let mut recovered = Vec::new();
    let mut args = head.into_iter();
    while let Some(arg) = args.next() {
        if arg == "-frames:v" {
            assert_eq!(args.next().as_deref(), Some("1"));
        } else {
            recovered.push(arg);
        }
    }
    assert_eq!(recovered, full);
}

/// A rolling copy rebases its timestamps once per process, so the source
/// clock its first fragment proves maps every later sample of the same
/// process back to the source picture FFmpeg copied, after a seek and with
/// audio muxed beside it. The picture clock records every picture here, so
/// each mapped time is checked against FFmpeg's own record.
#[test]
fn a_rolling_copys_first_fragment_clock_maps_every_later_sample() {
    // An open-GOP seek opens on leading pictures; timing needs no clean opening.
    for kind in ["closed-gop", "open-gop"] {
        rolling_copy_clock_maps_every_later_sample(kind);
    }
}

fn rolling_copy_clock_maps_every_later_sample(kind: &str) {
    use crate::fmp4::{FragmentReader, Unit};

    let (stream, observed) = crate::testfixtures::rolling_copy_with_picture_clock(kind, 3.0);
    let mut reader = FragmentReader::new();
    reader.push(&stream);
    let mut init = None;
    let mut fragments = Vec::new();
    while let Some(unit) = reader.next_unit().expect("copy parses") {
        match unit {
            Unit::Init(parsed) => init = Some(parsed),
            Unit::Fragment(fragment) => fragments.push(fragment),
            Unit::Trailer => {}
        }
    }
    let init = init.expect("init");
    let video = init.video().expect("video").clone();
    assert!(fragments.len() >= 3, "{} fragments", fragments.len());
    let first_count = fragments[0]
        .track(video.id)
        .expect("first video")
        .sample_count();
    let clock = crate::fmp4::video_splice::observe_copy_picture_timing(
        &fragments[0],
        &init,
        &observed[..first_count],
    )
    .expect("the first fragment binds");

    let mut index = 0;
    let mut next_decode = None;
    for fragment in &fragments {
        let track = fragment.track(video.id).expect("video fragment");
        if let Some(next) = next_decode {
            assert_eq!(track.base_decode_time, next, "fragments follow one another");
        }
        let mut dts = track.base_decode_time;
        for (sample, _) in fragment.samples_with_bytes(video.id) {
            let media_pts = u64::try_from(i128::from(dts) + i128::from(sample.cto))
                .expect("a presented sample");
            assert_eq!(
                clock.source_pts(media_pts, index == 0),
                Some(observed[index].pts),
                "{kind} sample {index}"
            );
            dts += u64::from(sample.duration);
            index += 1;
        }
        next_decode = Some(dts);
    }
    assert_eq!(index, observed.len(), "every picture was checked");
}

/// No index block traces its headers on any platform: the proof reads the
/// source tap, so FFmpeg's log carries no evidence.
#[test]
fn no_index_argv_traces_its_headers() {
    for file in index_fixture_files() {
        for pair in every_copy_option().windows(2) {
            let args = copy_index_shared_args_with_input(&file, "/dev/fd/3", pair);
            assert!(
                !args.iter().any(|arg| arg.contains("trace_headers")),
                "{args:?}"
            );
        }
    }
}

#[test]
fn the_source_tap_copies_the_source_video_with_no_deleting_filter() {
    let tap = hevc_source_tap_args("pipe:5");
    let filters: Vec<_> = tap
        .windows(2)
        .filter(|pair| pair[0].starts_with("-bsf"))
        .map(|pair| pair[1].as_str())
        .collect();
    assert_eq!(filters, ["hevc_mp4toannexb"], "{tap:?}");
    assert!(contains_run(&tap, &["-c:v".into(), "copy".into()]));
    assert!(contains_run(&tap, &["-tag:v".into(), "hev1".into()]));
    assert!(contains_run(&tap, &["-map".into(), "0:v:0".into()]));
    assert!(tap.ends_with(&["-f".to_owned(), "mp4".to_owned(), "pipe:5".to_owned()]));
    assert!(
        !tap.contains(&"-i".to_owned()),
        "an output, never a second read"
    );
}

/// The live copy's range recipe: the clock recipe unchanged, then for HEVC
/// alone a source tap of one packet per fragment on its own descriptor.
#[test]
fn a_live_copy_range_taps_its_hevc_source_on_its_own_descriptor() {
    for codec in ["hevc", "h264"] {
        let mut file = hevc_dv();
        file.video_codec = Some(codec.into());
        for video in every_copy_option() {
            let args = |tap| {
                copy_pipe_args_with_index_packet_clock_and_source_tap(
                    &file,
                    12.5,
                    None,
                    true,
                    Pacing::unpaced(),
                    video,
                    None,
                    "pipe:6",
                    "pipe:7",
                    tap,
                )
            };
            let clocked = copy_pipe_args_with_index_and_packet_clock(
                &file,
                12.5,
                None,
                true,
                Pacing::unpaced(),
                video,
                None,
                "pipe:6",
                "pipe:7",
            )
            .expect("clock recipe");
            let tapped = args("pipe:8").expect("tap recipe");
            assert_eq!(&tapped[..clocked.len()], clocked.as_slice());
            let tap = &tapped[clocked.len()..];
            if codec == "hevc" {
                assert_eq!(tap, hevc_range_source_tap_args("pipe:8"));
                assert!(tap.windows(2).any(|pair| pair[0] == "-movflags"
                    && pair[1].split('+').any(|flag| flag == "frag_every_frame")));
            } else {
                assert!(tap.is_empty(), "{tap:?}");
            }
            assert!(!tapped.iter().any(|arg| arg.contains("trace_headers")));
            for refused in ["pipe:6", "pipe:7", "pipe:2", "tap.mp4"] {
                assert!(args(refused).is_err(), "{refused}");
            }
        }
    }
}

/// Avatar (2026-12) refused as `hevc_configuration_unsupported` on its live
/// copy: the range child transcoded TrueHD, whose encoder's header dump
/// shares stderr with the `trace_headers` dump the copy then parsed. The
/// copy now reads its configuration from the source tap. This runs the real
/// range argv of an HEVC + TrueHD source with the audio transcoded, from
/// the start and after a seek, and checks that the tap's packets are the
/// canonical output's and the clock's one for one, all under one digest,
/// with nothing taken from the log but the damaged-read scan.
#[test]
fn a_live_copy_transcoding_truehd_inspects_its_hevc_from_the_tap() {
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir().expect("fixture dir");
    let source = dir.path().join("hevc-truehd.mkv");
    let made = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=128x72:rate=24:duration=6",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
        ])
        .args(["-map", "0:v", "-map", "1:a", "-c:v", "libx265"])
        .args([
            "-x265-params",
            "keyint=24:bframes=2:repeat-headers=1:log-level=error",
        ])
        .args([
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "truehd",
            "-strict",
            "experimental",
        ])
        .args(["-ac", "2"])
        .arg(&source)
        .output()
        .expect("ffmpeg must be installed to run this test");
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );

    let mut file = hevc_dv();
    file.path = source.clone();
    file.hdr = None;
    file.hdr_format = None;
    file.video_profile = Some("Main".into());
    file.bit_depth = Some(8);
    let video = CopyVideoOptions::new(false, false);
    let mut digests = std::collections::BTreeSet::new();
    for start in [0.0, 2.3] {
        let argv = copy_pipe_args_with_index_packet_clock_and_source_tap(
            &file,
            start,
            Some(0),
            true,
            Pacing::unpaced(),
            video,
            None,
            "pipe:6",
            "pipe:7",
            "pipe:8",
        )
        .expect("range recipe");
        assert!(
            !argv.iter().any(|arg| arg.contains("trace_headers")),
            "{argv:?}"
        );
        let out = |name: &str| dir.path().join(format!("{start}-{name}"));
        let argv: Vec<String> = argv
            .into_iter()
            .map(|arg| match arg.as_str() {
                "pipe:6" => out("canonical.mp4").to_string_lossy().into_owned(),
                "pipe:7" => out("clock.txt").to_string_lossy().into_owned(),
                "pipe:8" => out("tap.mp4").to_string_lossy().into_owned(),
                _ => arg,
            })
            .collect();
        let run = Command::new("ffmpeg")
            .args(&argv)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .output()
            .expect("ffmpeg");
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let mut faults = crate::hevc_configuration::SourceFaults::default();
        faults.feed(&run.stderr);
        assert_eq!(
            faults.fault(),
            None,
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );

        let mut tap =
            crate::hevc_configuration::RangeTap::for_copy(video.promotes_parameter_sets(), false);
        let mut inspected = Vec::new();
        for chunk in std::fs::read(out("tap.mp4"))
            .expect("tap")
            .chunks(32 * 1024)
        {
            tap.feed(chunk, 1 << 24, |packet| inspected.push(packet))
                .expect("tap reads");
        }
        assert_eq!(tap.refusal(), None);
        let range = tap.finish_range().expect("range inspection");
        let mut reader = crate::fmp4::FragmentReader::new();
        reader.push(&std::fs::read(out("canonical.mp4")).expect("canonical"));
        let mut canonical = 0;
        let mut track = 0;
        while let Some(unit) = reader.next_unit().expect("canonical parses") {
            match unit {
                crate::fmp4::Unit::Init(init) => track = init.video().expect("video").id,
                crate::fmp4::Unit::Fragment(fragment) => {
                    canonical += fragment.track(track).map_or(0, |run| run.sample_count())
                }
                crate::fmp4::Unit::Trailer => {}
            }
        }
        let clock = std::fs::read_to_string(out("clock.txt")).expect("clock");
        let clock = clock.lines().filter(|line| !line.starts_with('#')).count();
        assert!(canonical > 24, "start {start}: {canonical}");
        assert_eq!(inspected.len(), canonical, "start {start}");
        assert_eq!(clock, canonical, "start {start}");
        assert_eq!(range.packets, canonical as u64);
        assert!(inspected
            .iter()
            .enumerate()
            .all(|(at, packet)| packet.sequence == at as u64
                && packet.configuration_sha256 == range.configuration_sha256));
        digests.insert(range.configuration_sha256);
    }
    assert_eq!(
        digests.len(),
        1,
        "a seeked range has the head's configuration"
    );
}
