/// Admission as a boolean. Production reads the richer comparison; these
/// regressions are about the verdict, which must stay identical.
fn probes_describe_same_input(stored: &str, held: &str) -> Result<bool, String> {
    Ok(super::compare_probe_documents(stored, held)?.same)
}

/// A production file on `media1`: 4K HEVC Dolby Vision Profile 8 in MP4
/// with E-AC-3 Atmos, scanned by the reporter the daemon used then —
/// which is not the one it probes the held descriptor with now.
fn legacy_reporter_probe() -> serde_json::Value {
    serde_json::from_str(
            r#"{
            "streams": [
                {"index": 0, "codec_type": "video", "codec_name": "hevc",
                 "profile": "Main 10", "codec_tag_string": "hvc1",
                 "width": 3840, "height": 2076, "coded_width": 3840, "coded_height": 2076,
                 "pix_fmt": "yuv420p10le", "level": 153, "color_range": "tv",
                 "color_space": "bt2020nc", "color_transfer": "smpte2084",
                 "color_primaries": "bt2020", "chroma_location": "topleft",
                 "field_order": "progressive", "has_b_frames": 2,
                 "extradata_size": 110, "nal_length_size": "4",
                 "r_frame_rate": "24000/1001", "avg_frame_rate": "24000/1001",
                 "time_base": "1/24000", "start_pts": 0, "start_time": "0.000000",
                 "closed_captions": 0, "film_grain": 0, "refs": 1,
                 "disposition": {"default": 1, "forced": 0, "attached_pic": 0,
                                 "hearing_impaired": 0, "visual_impaired": 0},
                 "tags": {"language": "eng", "handler_name": "VideoHandler",
                          "vendor_id": "[0][0][0][0]"},
                 "side_data_list": [{"side_data_type": "DOVI configuration record",
                                     "dv_version_major": 1, "dv_version_minor": 0,
                                     "dv_profile": 8, "dv_level": 6,
                                     "rpu_present_flag": 1, "el_present_flag": 0,
                                     "bl_present_flag": 1,
                                     "dv_bl_signal_compatibility_id": 1}]},
                {"index": 1, "codec_type": "audio", "codec_name": "eac3",
                 "codec_tag_string": "ec-3", "channels": 6, "sample_rate": "48000",
                 "channel_layout": "5.1(side)", "sample_fmt": "fltp",
                 "time_base": "1/48000", "start_pts": 0, "start_time": "0.000000",
                 "disposition": {"default": 1, "forced": 0, "attached_pic": 0,
                                 "hearing_impaired": 0, "visual_impaired": 0},
                 "tags": {"language": "eng", "handler_name": "SoundHandler",
                          "vendor_id": "[0][0][0][0]"}}
            ],
            "chapters": [{"id": 0, "time_base": "1/1000", "start": 0,
                          "start_time": "0.000000", "end": 600000,
                          "end_time": "600.000000"}],
            "format": {"filename": "/media/movies/Harbor Lights (2024)/Harbor Lights (2024) WEBDL-2160p.mp4",
                       "format_name": "mov,mp4,m4a,3gp,3g2,mj2", "nb_streams": 2,
                       "duration": "11361.520000", "size": "81604378624",
                       "bit_rate": "2231402"}
        }"#,
        )
        .expect("fixture")
}

/// The same bytes through the reporter the daemon probes with now: every
/// one of these differences was measured on `media1` on 2026-09-17 between
/// FFprobe 5.1.9 and jellyfin-ffmpeg 8.1.2 over one unchanged file.
fn current_reporter_probe() -> serde_json::Value {
    let mut current = legacy_reporter_probe();
    current["format"]["filename"] = serde_json::json!("/dev/fd/3");
    current["format"]["nb_stream_groups"] = serde_json::json!(0);
    current["format"]["duration"] = serde_json::json!("11361.477000");
    current["format"]["bit_rate"] = serde_json::json!("2231440");
    for stream in current["streams"].as_array_mut().expect("streams") {
        let fields = stream.as_object_mut().expect("stream");
        for dropped in ["closed_captions", "film_grain", "refs"] {
            fields.remove(dropped);
        }
        fields.insert("view_ids_available".to_owned(), serde_json::json!(""));
        fields.insert("view_pos_available".to_owned(), serde_json::json!(""));
        stream["disposition"]["multilayer"] = serde_json::json!(0);
        stream["disposition"]["non_diegetic"] = serde_json::json!(0);
        stream["tags"]
            .as_object_mut()
            .expect("tags")
            .remove("vendor_id");
    }
    current["streams"][0]["side_data_list"][0]["dv_md_compression"] = serde_json::json!("none");
    current["streams"][1]["profile"] = serde_json::json!("Dolby Digital Plus + Dolby Atmos");
    current["streams"][1]["initial_padding"] = serde_json::json!(0);
    current["streams"][1]["mime_codec_string"] = serde_json::json!("ec-3");
    current["streams"][1]["dmix_mode"] = serde_json::json!("0");
    current["streams"][1]["start_pts"] = serde_json::json!(-5);
    current["streams"][1]["start_time"] = serde_json::json!("-0.005000");
    current["streams"][1]["tags"]["name"] = serde_json::json!("GROUP DDP5.1 Atmos");
    plurx_core::scan::probe::stamp_reporter(&mut current, "ffprobe version 8.1.2-Jellyfin");
    current
}

/// A stored probe carrying the HEVC parameter-set census still describes
/// the bytes a fresh probe of the same file reads. Without this every
/// encoded session of a censused HEVC title was refused as
/// `vod_source_rescan_required`, and a reanalysis only earned it a new
/// census and the same refusal.
#[test]
fn a_recorded_hevc_census_is_not_a_change_in_the_source() {
    let held = current_reporter_probe();
    let mut stored = held.clone();
    stored[plurx_core::transcode::hevc_census::PROBE_KEY] = serde_json::json!({
        "revision": 1, "verdict": "varying", "size": 1, "mtime": 1,
        "samples": 7, "differing": 7,
    });
    let comparison =
        super::compare_probe_documents(&stored.to_string(), &held.to_string()).expect("compare");
    assert!(comparison.same, "{:?}", comparison.differences);
    assert!(
        !comparison.admitted_on_reporter_drift,
        "one build on both sides compares the whole document"
    );
    // Still a real comparison: a changed fact beside the record refuses.
    stored["streams"][0]["width"] = serde_json::json!(1920);
    assert!(
        !super::compare_probe_documents(&stored.to_string(), &held.to_string())
            .expect("compare")
            .same
    );
}

/// A title's FEL qualification verdict is stored beside its Dolby Vision
/// facts in the probe document. Without this exemption storing a verdict
/// made every later encoded session of the title refuse as
/// `vod_source_rescan_required` ("/plurx_dv_fel_v1 missing").
#[test]
fn a_fel_qualification_verdict_is_not_a_change_in_the_source() {
    let held = current_reporter_probe();
    let mut stored = held.clone();
    stored[plurx_core::transcode::dv_fel_qualification::PROBE_KEY] = serde_json::json!({
        "schema": 1, "identity": "a".repeat(64), "admitted": false,
    });
    let comparison =
        super::compare_probe_documents(&stored.to_string(), &held.to_string()).expect("compare");
    assert!(comparison.same, "{:?}", comparison.differences);
    stored["streams"][0]["width"] = serde_json::json!(1920);
    assert!(
        !super::compare_probe_documents(&stored.to_string(), &held.to_string())
            .expect("compare")
            .same
    );
}

/// Background content analysis adds application metadata without changing
/// media. Same-reporter comparison must ignore that record alone, including
/// unavailable/negative reports, while still rejecting actual stream drift.
#[test]
fn a_content_encoding_report_is_not_a_source_change_for_the_same_reporter() {
    let held = current_reporter_probe();
    for outcome in ["measured", "scorer_unavailable", "bounded_failure"] {
        let mut stored = held.clone();
        stored[plurx_core::store::CONTENT_ENCODING_PROBE_KEY] = serde_json::json!({
            "context": {"version": 1, "engine": "fixture", "threads": 2},
            "outcome": outcome, "source_sha256": "a".repeat(64), "windows": [],
        });
        let comparison = super::compare_probe_documents(&stored.to_string(), &held.to_string())
            .expect("compare unchanged source with content metadata");
        assert!(comparison.same, "{outcome}: {:?}", comparison.differences);
        assert!(!comparison.admitted_on_reporter_drift);

        // Use a fact present in both probes. The current reporter omits
        // `refs`, and optional field omission is not source replacement.
        stored["streams"][0]["width"] = serde_json::json!(1920);
        let changed = super::compare_probe_documents(&stored.to_string(), &held.to_string())
            .expect("compare changed stream with content metadata");
        assert!(!changed.same, "{outcome}: real stream changes must refuse");
        assert!(!changed.admitted_on_reporter_drift);
        assert!(changed.rendered_differences().contains("/streams/0/width"));
    }
}

/// Fenced title publication adds application metadata to the stored probe.
/// Source identity compares the underlying media; title eligibility and its
/// publication fences remain independently enforced by their owners.
#[test]
fn a_dv_title_report_is_not_a_source_change_for_either_reporter_direction() {
    use plurx_core::scan::dv_title::{DvTitleStats, TitleConstant, SCHEMA};

    let title = DvTitleStats {
        schema: SCHEMA,
        complete: true,
        decoded_frames: 17_983,
        valid_l1_frames: 17_983,
        missing_l1_frames: 0,
        invalid_l1_frames: 0,
        max_l1_pq: Some(3441),
        mastering_luminance: TitleConstant::Unknown,
        mastering_primaries: TitleConstant::Unknown,
        el_kind: plurx_core::scan::dv_title::TitleConstant::Unknown,
    };
    let held = current_reporter_probe();
    for different_reporter in [false, true] {
        let mut stored = held.clone();
        stored[plurx_core::scan::dv_title::PROBE_FIELD] =
            serde_json::to_value(title).expect("title report");
        if different_reporter {
            plurx_core::scan::probe::stamp_reporter(&mut stored, "ffprobe version 5.1.9");
        }
        // Normalization is symmetric: neither operand's application metadata
        // can make unchanged media appear replaced.
        for (left, right) in [(&stored, &held), (&held, &stored)] {
            let comparison = super::compare_probe_documents(&left.to_string(), &right.to_string())
                .expect("compare title enrichment");
            assert!(comparison.same, "{:?}", comparison.differences);
            assert_eq!(comparison.admitted_on_reporter_drift, different_reporter);
        }

        stored["streams"][0]["width"] = serde_json::json!(1920);
        let changed = super::compare_probe_documents(&stored.to_string(), &held.to_string())
            .expect("compare changed media beside title enrichment");
        assert!(!changed.same);
        assert!(changed.rendered_differences().contains("/streams/0/width"));
    }

    // Only the exact application-owned key is excluded. The same reporter's
    // strict comparison still refuses an unrelated, unknown root field.
    let mut unknown = held.clone();
    unknown[plurx_core::scan::dv_title::PROBE_FIELD] =
        serde_json::to_value(title).expect("title report");
    unknown["unexpected_probe_field"] = serde_json::json!(true);
    let comparison = super::compare_probe_documents(&unknown.to_string(), &held.to_string())
        .expect("compare unrelated root field");
    assert!(!comparison.same);
    assert!(!comparison.admitted_on_reporter_drift);
    assert!(comparison
        .rendered_differences()
        .contains("/<unknown-field> missing"));
}

/// The production failure of 2026-11-11 (Avatar: Fire and Ash on a lab node): #1477
/// grafted pending FEL requests under `plurx_dv_fel_requests_v3`, the
/// normalizer's list of grafts did not name it, and a same-reporter
/// comparison refused the unchanged source as "/<unknown-field> missing", so
/// its processed Dolby Vision upgrade was declined. Grafts are now excluded by
/// their namespace, including ones nobody has written yet.
#[test]
fn every_application_graft_is_excluded_from_the_source_comparison() {
    let held = current_reporter_probe();
    let mut stored = held.clone();
    stored[plurx_core::transcode::dv_fel_qualification::REQUESTS_KEY] =
        serde_json::json!({"fixture": {"state": "pending"}});
    stored["plurx_a_graft_not_yet_written"] = serde_json::json!(1);
    for (left, right) in [(&stored, &held), (&held, &stored)] {
        let comparison = super::compare_probe_documents(&left.to_string(), &right.to_string())
            .expect("compare grafted probe");
        assert!(comparison.same, "{:?}", comparison.differences);
        assert!(!comparison.admitted_on_reporter_drift);
    }
    // The reporter stamp is the one application field kept: it is how a
    // comparison tells two FFprobe builds apart.
    let mut other_build = stored.clone();
    plurx_core::scan::probe::stamp_reporter(&mut other_build, "ffprobe version 5.1.9");
    let drift = super::compare_probe_documents(&other_build.to_string(), &held.to_string())
        .expect("compare across builds");
    assert!(drift.same, "{:?}", drift.differences);
    assert!(drift.admitted_on_reporter_drift);
    // A grafted document still refuses a changed source.
    stored["streams"][0]["width"] = serde_json::json!(1920);
    let changed = super::compare_probe_documents(&stored.to_string(), &held.to_string())
        .expect("compare changed media beside grafts");
    assert!(!changed.same);
    assert!(changed.rendered_differences().contains("/streams/0/width"));
}

/// The production failure this exists to stop: three refusals on `media1`
/// inside four minutes, on a file nothing had touched, because the scan
/// and the held-descriptor probe came from different FFprobe builds. 5,061
/// of the 5,955 files in that library carry a scan from the older one, so
/// this is not one title.
#[test]
fn a_different_reporter_admits_its_schema_drift_over_the_same_bytes() {
    let legacy = legacy_reporter_probe().to_string();
    let current = current_reporter_probe().to_string();
    let comparison = super::compare_probe_documents(&legacy, &current).expect("compare");
    assert!(comparison.same, "{:?}", comparison.differences);
    assert!(comparison.admitted_on_reporter_drift);
    assert!(comparison.differences.is_empty());
    // Symmetric between two named builds, because a replicated catalog can
    // be newer than the node reading it.
    let mut legacy_named: serde_json::Value = serde_json::from_str(&legacy).expect("fixture");
    plurx_core::scan::probe::stamp_reporter(&mut legacy_named, "ffprobe version 5.1.9-0+deb12u1");
    let reversed =
        super::compare_probe_documents(&current, &legacy_named.to_string()).expect("compare");
    assert!(reversed.same, "{:?}", reversed.differences);
    assert!(reversed.admitted_on_reporter_drift);
    let forward =
        super::compare_probe_documents(&legacy_named.to_string(), &current).expect("compare");
    assert!(forward.same, "{:?}", forward.differences);
}

/// The reason the comparison exists is unchanged: a same-size, same-second
/// replacement must not pair fresh bytes with stale geometry, tracks,
/// cadence or color. Every one of these is still a refusal across the same
/// reporter drift that the case above admits whole.
#[test]
fn a_different_reporter_still_refuses_every_measured_media_change() {
    let legacy = legacy_reporter_probe().to_string();
    let drifted = current_reporter_probe();
    let control = super::compare_probe_documents(&legacy, &drifted.to_string()).expect("control");
    assert!(control.same);
    // The premise of every case below: this pair reaches the narrower
    // comparison. Without it the loop would only prove that refusal still
    // works on the whole-document path.
    assert!(control.admitted_on_reporter_drift);
    for (pointer, replacement) in [
        ("/streams/0/width", serde_json::json!(1920)),
        ("/streams/0/height", serde_json::json!(1080)),
        ("/streams/0/pix_fmt", serde_json::json!("yuv420p")),
        ("/streams/0/codec_name", serde_json::json!("h264")),
        ("/streams/0/profile", serde_json::json!("Main")),
        ("/streams/0/level", serde_json::json!(120)),
        ("/streams/0/color_transfer", serde_json::json!("bt709")),
        ("/streams/0/color_primaries", serde_json::json!("bt709")),
        ("/streams/0/r_frame_rate", serde_json::json!("30000/1001")),
        ("/streams/0/avg_frame_rate", serde_json::json!("30000/1001")),
        ("/streams/0/time_base", serde_json::json!("1/30000")),
        ("/streams/0/field_order", serde_json::json!("tt")),
        ("/streams/0/codec_tag_string", serde_json::json!("dvh1")),
        ("/streams/0/disposition/default", serde_json::json!(0)),
        (
            "/streams/0/side_data_list/0/dv_profile",
            serde_json::json!(5),
        ),
        (
            "/streams/0/side_data_list/0/bl_present_flag",
            serde_json::json!(0),
        ),
        ("/streams/1/codec_type", serde_json::json!("data")),
        ("/streams/1/codec_name", serde_json::json!("ac3")),
        ("/streams/1/channels", serde_json::json!(8)),
        ("/streams/1/channel_layout", serde_json::json!("7.1")),
        ("/streams/1/sample_rate", serde_json::json!("44100")),
        ("/streams/1/sample_fmt", serde_json::json!("s16")),
        ("/streams/1/tags/language", serde_json::json!("fra")),
        ("/streams/1/disposition/forced", serde_json::json!(1)),
        ("/format/size", serde_json::json!("81604378625")),
        ("/format/nb_streams", serde_json::json!(3)),
        ("/format/format_name", serde_json::json!("matroska,webm")),
        ("/format/duration", serde_json::json!("11000.000000")),
        ("/chapters/0/end", serde_json::json!(660000)),
    ] {
        let mut held = drifted.clone();
        *held.pointer_mut(pointer).expect(pointer) = replacement;
        let comparison = super::compare_probe_documents(&legacy, &held.to_string()).expect(pointer);
        assert!(!comparison.same, "{pointer} is a measured media fact");
        assert!(!comparison.admitted_on_reporter_drift);
    }
    let mut fewer = drifted.clone();
    fewer["streams"].as_array_mut().expect("streams").pop();
    assert!(
        !super::compare_probe_documents(&legacy, &fewer.to_string())
            .expect("track count")
            .same
    );
    let mut chaptered = drifted.clone();
    chaptered["chapters"]
        .as_array_mut()
        .expect("chapters")
        .push(
            serde_json::json!({"id": 1, "time_base": "1/1000", "start": 600000,
                                     "start_time": "600.000000", "end": 1200000,
                                     "end_time": "1200.000000"}),
        );
    assert!(
        !super::compare_probe_documents(&legacy, &chaptered.to_string())
            .expect("added chapter")
            .same
    );
}

/// Every fact the projection names is compared strictly, including its
/// absence. A replacement that simply does not report a property is not
/// evidence that the property is unknown — the stored scan measured it.
#[test]
fn a_fact_only_one_document_reports_is_a_refusal_not_an_unknown() {
    let legacy = legacy_reporter_probe().to_string();
    for pointer in [
        "/streams/0/color_range",
        "/streams/0/color_transfer",
        "/streams/0/color_primaries",
        "/streams/0/pix_fmt",
        "/streams/0/level",
        "/streams/0/profile",
        "/streams/0/extradata_size",
        "/streams/0/field_order",
        "/streams/1/channel_layout",
        "/streams/1/channels",
        "/streams/1/sample_rate",
        "/streams/1/tags/language",
        "/format/duration",
        "/format/size",
        "/format/format_name",
    ] {
        let mut held = current_reporter_probe();
        let (parent, field) = pointer.rsplit_once('/').expect("pointer");
        held.pointer_mut(parent)
            .expect(parent)
            .as_object_mut()
            .expect(parent)
            .remove(field)
            .unwrap_or_else(|| panic!("{pointer} is in the fixture"));
        assert!(
            !super::compare_probe_documents(&legacy, &held.to_string())
                .expect(pointer)
                .same,
            "{pointer} reported only by the scan must refuse"
        );
        let mut stored = legacy_reporter_probe();
        stored
            .pointer_mut(parent)
            .expect(parent)
            .as_object_mut()
            .expect(parent)
            .remove(field);
        assert!(
            !super::compare_probe_documents(
                &stored.to_string(),
                &current_reporter_probe().to_string()
            )
            .expect(pointer)
            .same,
            "{pointer} reported only by the held probe must refuse"
        );
    }
}

/// Side data is carried whole and keyed by type, so a record this
/// projection never heard of still refuses when it appears or disappears.
/// HDR10+ is the case that matters: `detect_hdr_format` classifies a
/// source from a dynamic-metadata record alone, and an HDR10+ title
/// replaced by a plain HDR10 one differs in nothing else.
#[test]
fn a_side_data_record_that_appears_or_disappears_refuses() {
    let legacy_base = legacy_reporter_probe();
    for record in [
        serde_json::json!({"side_data_type": "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)",
                               "application version": 1}),
        serde_json::json!({"side_data_type": "Mastering display metadata",
                               "max_luminance": "1000/1", "min_luminance": "1/10000"}),
        serde_json::json!({"side_data_type": "Content light level metadata",
                               "max_content": 1000, "max_average": 400}),
        serde_json::json!({"side_data_type": "Display Matrix", "rotation": -90}),
        serde_json::json!({"side_data_type": "Stereo 3D", "type": "side by side"}),
    ] {
        let mut stored = legacy_base.clone();
        stored["streams"][0]["side_data_list"]
            .as_array_mut()
            .expect("side data")
            .push(record.clone());
        assert!(
            !super::compare_probe_documents(
                &stored.to_string(),
                &current_reporter_probe().to_string()
            )
            .expect("compare")
            .same,
            "a dropped {record} must refuse"
        );
        let mut held = current_reporter_probe();
        held["streams"][0]["side_data_list"]
            .as_array_mut()
            .expect("side data")
            .push(record.clone());
        assert!(
            !super::compare_probe_documents(&legacy_base.to_string(), &held.to_string())
                .expect("compare")
                .same,
            "an added {record} must refuse"
        );
    }
    // A Dolby Vision record whose delivery facts moved is still a refusal
    // even though the record type is unchanged.
    let mut held = current_reporter_probe();
    held["streams"][0]["side_data_list"][0]["dv_bl_signal_compatibility_id"] = serde_json::json!(4);
    assert!(
        !super::compare_probe_documents(&legacy_base.to_string(), &held.to_string())
            .expect("compare")
            .same
    );
}

/// A stream list that is not an array cannot be projected, so the
/// whole-document verdict has to stand rather than a comparison of
/// nothing at all.
#[test]
fn a_malformed_stream_list_keeps_the_whole_document_verdict() {
    let legacy = legacy_reporter_probe().to_string();
    for broken in [
        serde_json::json!({}),
        serde_json::Value::Null,
        serde_json::json!("two"),
    ] {
        let mut held = current_reporter_probe();
        held["streams"] = broken.clone();
        let comparison =
            super::compare_probe_documents(&legacy, &held.to_string()).expect("compare");
        assert!(!comparison.same, "streams {broken} must refuse");
        assert!(!comparison.admitted_on_reporter_drift);
    }
    let mut held = current_reporter_probe();
    held.as_object_mut().expect("document").remove("streams");
    assert!(
        !super::compare_probe_documents(&legacy, &held.to_string())
            .expect("compare")
            .same
    );
}

/// The tolerance is relative, so it cannot swallow a quarter of a short
/// clip, and it is exercised at its own boundary.
#[test]
fn the_duration_tolerance_is_relative_and_exact_at_its_boundary() {
    let legacy = legacy_reporter_probe();
    let stored_seconds = 11361.520_f64;
    let tolerance = (stored_seconds * super::FACT_DURATION_DRIFT_FRACTION).clamp(
        super::FACT_DURATION_TOLERANCE_MIN_SECONDS,
        super::FACT_DURATION_TOLERANCE_MAX_SECONDS,
    );
    assert!((tolerance - 1.1361520).abs() > f64::EPSILON || tolerance <= 1.0);
    for (delta, admitted) in [
        (0.043_f64, true),
        (tolerance, true),
        (tolerance + 0.001, false),
        (300.0, false),
    ] {
        let mut held = current_reporter_probe();
        held["format"]["duration"] = serde_json::json!(format!("{:.6}", stored_seconds - delta));
        assert_eq!(
            super::compare_probe_documents(&legacy.to_string(), &held.to_string())
                .expect("compare")
                .same,
            admitted,
            "duration delta {delta}"
        );
    }
    // A four-second clip gets the floor, not a quarter of itself.
    let mut short_stored = legacy_reporter_probe();
    short_stored["format"]["duration"] = serde_json::json!("4.000000");
    let mut short_held = current_reporter_probe();
    short_held["format"]["duration"] = serde_json::json!("3.100000");
    assert!(
        !super::compare_probe_documents(&short_stored.to_string(), &short_held.to_string())
            .expect("compare")
            .same,
        "a 0.9s change in a 4s clip is not reporter drift"
    );
    short_held["format"]["duration"] = serde_json::json!("3.980000");
    assert!(
        super::compare_probe_documents(&short_stored.to_string(), &short_held.to_string())
            .expect("compare")
            .same,
        "20ms on a 4s clip is inside the floor"
    );
    // A duration neither side can state is not silently uncompared.
    for unparsable in [
        serde_json::json!("N/A"),
        serde_json::json!("nan"),
        serde_json::json!("inf"),
    ] {
        let mut held = current_reporter_probe();
        held["format"]["duration"] = unparsable.clone();
        assert!(
            !super::compare_probe_documents(&legacy.to_string(), &held.to_string())
                .expect("compare")
                .same,
            "duration {unparsable} must refuse"
        );
    }
}

/// The held probe naming itself is what proves a different reporter. A
/// probe that could not name itself proves nothing, and must not be read
/// as a difference — that direction weakens the gate.
#[test]
fn an_unnamed_held_probe_is_not_proof_of_a_different_reporter() {
    let mut stored = legacy_reporter_probe();
    plurx_core::scan::probe::stamp_reporter(&mut stored, "ffprobe version 8.1.2-Jellyfin");
    let mut held: serde_json::Value = current_reporter_probe();
    held.as_object_mut()
        .expect("document")
        .remove(plurx_core::scan::probe::REPORTER_FIELD);
    // Identical bytes, one stamped scan, one probe that could not say who
    // it was: the whole-document comparison stands, drift and all.
    let comparison =
        super::compare_probe_documents(&stored.to_string(), &held.to_string()).expect("same");
    assert!(!comparison.same);
    assert!(!comparison.admitted_on_reporter_drift);
}

/// The refusal sentence names the stamp rather than calling it unknown,
/// because on a library scanned before this landed it is the most common
/// difference an operator will read.
#[test]
fn the_reporter_stamp_is_nameable_in_a_refusal() {
    let mut stored = legacy_reporter_probe();
    stored["streams"][0]["width"] = serde_json::json!(1920);
    let mut held = legacy_reporter_probe();
    plurx_core::scan::probe::stamp_reporter(&mut held, "ffprobe version 8.1.2-Jellyfin");
    held["streams"][1]["index"] = serde_json::json!(7);
    let rendered = super::compare_probe_documents(&stored.to_string(), &held.to_string())
        .expect("compare")
        .rendered_differences();
    assert!(rendered.contains("/plurx_probe_reporter"), "{rendered}");
    assert!(!rendered.contains("<unknown-field>"), "{rendered}");
}

/// The relaxation is bought by evidence and nothing else. Two documents
/// from the same reporter are still compared whole, so a field that build
/// reports on both sides still refuses when it moves.
#[test]
fn the_same_reporter_still_demands_the_whole_document() {
    let mut stored = legacy_reporter_probe();
    plurx_core::scan::probe::stamp_reporter(&mut stored, "ffprobe version 8.1.2-Jellyfin");
    let mut held = stored.clone();
    held["streams"][0]["refs"] = serde_json::json!(2);
    let comparison =
        super::compare_probe_documents(&stored.to_string(), &held.to_string()).expect("same");
    assert!(!comparison.same);
    assert!(!comparison.admitted_on_reporter_drift);
    assert_eq!(comparison.rendered_differences(), "/streams/0/refs value");
    let mut unstamped = legacy_reporter_probe();
    unstamped["streams"][0]["refs"] = serde_json::json!(2);
    assert!(
        !super::compare_probe_documents(
            &legacy_reporter_probe().to_string(),
            &unstamped.to_string()
        )
        .expect("two unknown reporters")
        .same,
        "an unproved reporter difference is not a reporter difference"
    );
}

/// Sub-second duration drift over unchanged bytes was measured; a real
/// re-encode is not sub-second.
#[test]
fn duration_drift_is_bounded_by_a_second() {
    let legacy = legacy_reporter_probe().to_string();
    for (duration, admitted) in [
        ("11361.477000", true),
        ("11362.400000", true),
        ("11363.000000", false),
        ("11360.000000", false),
    ] {
        let mut held = current_reporter_probe();
        held["format"]["duration"] = serde_json::json!(duration);
        assert_eq!(
            super::compare_probe_documents(&legacy, &held.to_string())
                .expect(duration)
                .same,
            admitted,
            "duration {duration}"
        );
    }
}

/// The fact comparison pairs streams by position, so an unproved pairing
/// gets no relaxation at all: the whole-document verdict stands.
#[test]
fn an_unpairable_stream_list_keeps_the_whole_document_verdict() {
    let legacy = legacy_reporter_probe().to_string();
    for broken in [
        serde_json::json!(5),
        serde_json::Value::Null,
        serde_json::json!(-1),
        serde_json::json!("1"),
    ] {
        let mut held = current_reporter_probe();
        held["streams"][1]["index"] = broken.clone();
        assert!(
            !super::compare_probe_documents(&legacy, &held.to_string())
                .expect("compare")
                .same,
            "index {broken} is not a pairing"
        );
    }
    let mut held = current_reporter_probe();
    held["streams"][1]
        .as_object_mut()
        .expect("stream")
        .remove("index");
    assert!(
        !super::compare_probe_documents(&legacy, &held.to_string())
            .expect("compare")
            .same
    );
}

/// A reporter that cannot name the codec is not describing the stream the
/// other one described, so the spine is never treated as unknown.
#[test]
fn a_one_sided_codec_identity_is_a_refusal_not_an_unknown() {
    let legacy = legacy_reporter_probe().to_string();
    for field in ["codec_name", "codec_type"] {
        let mut held = current_reporter_probe();
        held["streams"][1]
            .as_object_mut()
            .expect("stream")
            .remove(field);
        let comparison = super::compare_probe_documents(&legacy, &held.to_string()).expect(field);
        assert!(!comparison.same, "{field} omitted on one side");
    }
}

/// reference film G's track arrangement: 4K HEVC, a default TrueHD Atmos track, a
/// second E-AC-3 track, and two AC-3 tracks. Only the two Atmos-capable
/// codecs have a derived profile a newer reporter can add.
fn atmos_capable_probe(
    truehd_profile: Option<serde_json::Value>,
    eac3_profile: Option<serde_json::Value>,
) -> String {
    let mut document = serde_json::json!({
        "streams": [
            {"index": 0, "codec_type": "video", "codec_name": "hevc",
             "width": 3840, "height": 2160, "r_frame_rate": "24000/1001"},
            {"index": 1, "codec_type": "audio", "codec_name": "truehd",
             "channels": 8, "sample_rate": "48000", "channel_layout": "7.1"},
            {"index": 2, "codec_type": "audio", "codec_name": "eac3",
             "channels": 6, "sample_rate": "48000", "channel_layout": "5.1(side)"},
            {"index": 3, "codec_type": "audio", "codec_name": "ac3", "channels": 6},
            {"index": 4, "codec_type": "audio", "codec_name": "ac3", "channels": 2}
        ],
        "chapters": [],
        "format": {"filename": "/media/library/w.mkv", "nb_streams": 5,
                   "duration": "9360.000000", "size": "77309411328"}
    });
    if let Some(profile) = truehd_profile {
        document["streams"][1]["profile"] = profile;
    }
    if let Some(profile) = eac3_profile {
        document["streams"][2]["profile"] = profile;
    }
    document.to_string()
}

fn eac3_atmos() -> serde_json::Value {
    serde_json::json!("Dolby Digital Plus + Dolby Atmos")
}

fn truehd_atmos() -> serde_json::Value {
    serde_json::json!("Dolby TrueHD + Dolby Atmos")
}

/// The reported incident. A July scan omitted `profile` on the E-AC-3
/// track; the playback node's newer FFprobe derives the Atmos name from
/// the extension type A flag. Nothing about the file changed, so the
/// encoded session must be admitted — in either direction, because a
/// replicated catalog can be newer than the node that reads it.
#[test]
fn held_probe_comparison_admits_the_legacy_eac3_atmos_profile_omission() {
    let legacy = atmos_capable_probe(None, None);
    let current = atmos_capable_probe(Some(truehd_atmos()), Some(eac3_atmos()));
    assert!(probes_describe_same_input(&legacy, &current).expect("legacy scan admitted"));
    assert!(probes_describe_same_input(&current, &legacy).expect("newer catalog admitted"));
    let eac3_only = atmos_capable_probe(None, Some(eac3_atmos()));
    assert!(probes_describe_same_input(&legacy, &eac3_only).expect("E-AC-3 alone"));
    assert!(probes_describe_same_input(&eac3_only, &legacy).expect("E-AC-3 alone reversed"));
    let truehd_only = atmos_capable_probe(Some(truehd_atmos()), None);
    assert!(probes_describe_same_input(&legacy, &truehd_only).expect("TrueHD alone"));
    assert!(probes_describe_same_input(&current, &current).expect("identical reports"));
}

/// The exception admits one measured omission and nothing more. Two
/// reported profiles are always compared, and "missing" is not null, an
/// empty string, a number, or a name nobody measured.
#[test]
fn held_probe_comparison_refuses_profile_differences_outside_the_exception() {
    let legacy = atmos_capable_probe(None, None);
    let atmos = atmos_capable_probe(None, Some(eac3_atmos()));
    let plain = atmos_capable_probe(None, Some(serde_json::json!("Dolby Digital Plus")));
    assert!(!probes_describe_same_input(&atmos, &plain).expect("reported disagreement"));
    assert!(!probes_describe_same_input(&plain, &atmos).expect("reported disagreement"));
    for reported in [
        serde_json::Value::Null,
        serde_json::json!(""),
        serde_json::json!(5),
        serde_json::json!("Dolby Digital Plus + Atmos"),
        truehd_atmos(),
    ] {
        let held = atmos_capable_probe(None, Some(reported.clone()));
        assert!(
            !probes_describe_same_input(&legacy, &held).expect("compare probes"),
            "{reported} must not read as the measured omission"
        );
        assert!(
            !probes_describe_same_input(&held, &legacy).expect("compare probes"),
            "{reported} must not read as the measured omission, reversed"
        );
    }
}

/// The pairing is by codec and by an explicit, equal, non-negative integer
/// index. An Atmos name on any other codec, or a stream list that moved,
/// buys nothing.
#[test]
fn held_probe_comparison_confines_the_atmos_exception_to_its_codecs_and_indices() {
    let base: serde_json::Value =
        serde_json::from_str(&atmos_capable_probe(None, None)).expect("fixture");
    for (at, codec_name, profile) in [
        (3usize, "ac3", "Dolby Digital Plus + Dolby Atmos"),
        (3, "aac", "Dolby Digital Plus + Dolby Atmos"),
        (3, "eac3", "Dolby TrueHD + Dolby Atmos"),
        (0, "hevc", "Dolby TrueHD + Dolby Atmos"),
    ] {
        let mut stored = base.clone();
        stored["streams"][at]["codec_name"] = serde_json::json!(codec_name);
        let mut held = stored.clone();
        held["streams"][at]["profile"] = serde_json::json!(profile);
        assert!(
            !probes_describe_same_input(&stored.to_string(), &held.to_string())
                .expect("compare probes"),
            "{codec_name} must not earn the Atmos exception"
        );
    }
    for broken in [
        serde_json::Value::Null,
        serde_json::json!(-1),
        serde_json::json!("2"),
        serde_json::json!(2.0),
    ] {
        let mut stored = base.clone();
        let mut held = base.clone();
        held["streams"][2]["profile"] = eac3_atmos();
        stored["streams"][2]["index"] = broken.clone();
        held["streams"][2]["index"] = broken.clone();
        assert!(
            !probes_describe_same_input(&stored.to_string(), &held.to_string())
                .expect("compare probes"),
            "index {broken} is not an explicit pairing"
        );
    }
    let mut unindexed = base.clone();
    unindexed["streams"][2]
        .as_object_mut()
        .expect("stream")
        .remove("index");
    let mut unindexed_held = unindexed.clone();
    unindexed_held["streams"][2]["profile"] = eac3_atmos();
    assert!(
        !probes_describe_same_input(&unindexed.to_string(), &unindexed_held.to_string())
            .expect("compare probes")
    );
    let mut renumbered = base.clone();
    renumbered["streams"][2]["profile"] = eac3_atmos();
    renumbered["streams"][2]["index"] = serde_json::json!(5);
    assert!(
        !probes_describe_same_input(&atmos_capable_probe(None, None), &renumbered.to_string())
            .expect("compare probes")
    );
    let mut reordered = base.clone();
    reordered["streams"][2]["profile"] = eac3_atmos();
    let streams = reordered["streams"].as_array_mut().expect("streams");
    streams.swap(1, 2);
    assert!(
        !probes_describe_same_input(&atmos_capable_probe(None, None), &reordered.to_string())
            .expect("compare probes")
    );
}

/// Everything the encoded recipe actually depends on still refuses, with
/// the admitted omission present at the same time.
#[test]
fn held_probe_comparison_still_refuses_media_changes_beside_the_atmos_omission() {
    let legacy = atmos_capable_probe(None, None);
    let current: serde_json::Value = serde_json::from_str(&atmos_capable_probe(
        Some(truehd_atmos()),
        Some(eac3_atmos()),
    ))
    .expect("fixture");
    assert!(probes_describe_same_input(&legacy, &current.to_string()).expect("control"));
    for (pointer, replacement) in [
        ("/streams/2/channels", serde_json::json!(8)),
        ("/streams/2/sample_rate", serde_json::json!("44100")),
        ("/streams/2/channel_layout", serde_json::json!("7.1")),
        ("/streams/2/codec_name", serde_json::json!("ac3")),
        ("/streams/2/codec_type", serde_json::json!("data")),
        ("/streams/0/width", serde_json::json!(1920)),
        ("/streams/0/height", serde_json::json!(1080)),
        ("/streams/0/r_frame_rate", serde_json::json!("30000/1001")),
        ("/streams/0/codec_name", serde_json::json!("h264")),
        ("/format/duration", serde_json::json!("9000.000000")),
        ("/format/size", serde_json::json!("77309411329")),
    ] {
        let mut held = current.clone();
        *held.pointer_mut(pointer).expect(pointer) = replacement;
        assert!(
            !probes_describe_same_input(&legacy, &held.to_string()).expect("compare probes"),
            "{pointer} is a measured media fact"
        );
    }
    let mut fewer = current.clone();
    fewer["streams"].as_array_mut().expect("streams").pop();
    assert!(!probes_describe_same_input(&legacy, &fewer.to_string()).expect("track count"));
    let mut chaptered = current.clone();
    chaptered["chapters"] = serde_json::json!([
        {"id": 0, "start_time": "0.000000", "end_time": "60.000000"}
    ]);
    assert!(!probes_describe_same_input(&legacy, &chaptered.to_string()).expect("added chapter"));
}

/// A refusal has to be diagnosable without dumping a probe into a log.
#[test]
fn held_probe_comparison_names_the_normalized_field_that_refused() {
    let legacy = atmos_capable_probe(None, None);
    let mut held: serde_json::Value = serde_json::from_str(&atmos_capable_probe(
        Some(truehd_atmos()),
        Some(eac3_atmos()),
    ))
    .expect("fixture");
    held["streams"][0]["width"] = serde_json::json!(1920);
    let comparison =
        super::compare_probe_documents(&legacy, &held.to_string()).expect("compare probes");
    assert!(!comparison.same);
    assert!(!comparison.truncated);
    assert_eq!(
        comparison.differences,
        vec![super::ProbeDifference {
            path: "/streams/0/width".to_string(),
            kind: super::ProbeDifferenceKind::Value,
        }]
    );
    assert_eq!(comparison.rendered_differences(), "/streams/0/width value");
    // Removing the deployed exception is what this whole change is about:
    // with it in place the E-AC-3 profile is not a difference at all.
    let admitted = super::compare_probe_documents(
        &legacy,
        &atmos_capable_probe(Some(truehd_atmos()), Some(eac3_atmos())),
    )
    .expect("compare probes");
    assert!(admitted.same);
    assert!(admitted.differences.is_empty());
    // The four kinds are distinguishable.
    let mut typed = held.clone();
    typed["streams"][0]["width"] = serde_json::json!("3840");
    let kinds = super::compare_probe_documents(&legacy, &typed.to_string())
        .expect("compare probes")
        .differences;
    assert_eq!(kinds[0].kind, super::ProbeDifferenceKind::Type);
    let mut shorter = held.clone();
    shorter["streams"].as_array_mut().expect("streams").pop();
    assert_eq!(
        super::compare_probe_documents(&legacy, &shorter.to_string())
            .expect("compare probes")
            .differences[0],
        super::ProbeDifference {
            path: "/streams".to_string(),
            kind: super::ProbeDifferenceKind::Length,
        }
    );
    let mut absent = held.clone();
    absent["streams"][0]
        .as_object_mut()
        .expect("stream")
        .remove("width");
    assert_eq!(
        super::compare_probe_documents(&legacy, &absent.to_string())
            .expect("compare probes")
            .differences[0]
            .kind,
        super::ProbeDifferenceKind::Missing
    );
}

/// The diagnostic is written to an operator log, so it may never carry a
/// title, a pathname, a private container tag name, or an unbounded list.
#[test]
fn held_probe_comparison_diagnostics_stay_bounded_and_carry_no_private_text() {
    let base: serde_json::Value =
        serde_json::from_str(&atmos_capable_probe(None, None)).expect("fixture");
    let mut stored = base.clone();
    stored["format"]["tags"] = serde_json::json!({
        "title": "reference film G (2024) Private Cut",
        "COMPANY_NAME": "a private label"
    });
    let mut held = base.clone();
    held["format"]["tags"] = serde_json::json!({
        "title": "reference film G (2024) Other Cut",
        "COMPANY_NAME": "a different private label"
    });
    let comparison = super::compare_probe_documents(&stored.to_string(), &held.to_string())
        .expect("compare probes");
    assert!(!comparison.same);
    assert!(!comparison.differences.is_empty());
    for difference in &comparison.differences {
        assert_eq!(difference.path, "/format/tags/<field>", "{difference:?}");
    }
    let rendered = comparison.rendered_differences();
    for secret in [
        "reference film G",
        "title",
        "COMPANY_NAME",
        "private",
        "/media/",
    ] {
        assert!(!rendered.contains(secret), "{rendered} leaked {secret}");
    }
    // An unknown field a future FFprobe adds is named by category only.
    let mut many_stored = base.clone();
    let mut many_held = base.clone();
    for at in 0..12 {
        let key = format!("some_future_field_{at}");
        many_stored["streams"][0][key.as_str()] = serde_json::json!(at);
        many_held["streams"][0][key.as_str()] = serde_json::json!(at + 1);
    }
    let many = super::compare_probe_documents(&many_stored.to_string(), &many_held.to_string())
        .expect("compare probes");
    assert_eq!(many.differences.len(), super::PROBE_DIFFERENCE_LIMIT);
    assert!(many.truncated);
    for difference in &many.differences {
        assert_eq!(difference.path, "/streams/0/<unknown-field>");
    }
    assert!(many.rendered_differences().ends_with("…more"));
    // A pathological nesting depth cannot grow a log line without bound.
    let mut deep_leaf = serde_json::json!("leaf");
    let mut deep_other = serde_json::json!("other leaf");
    for _ in 0..40 {
        deep_leaf = serde_json::json!({"a_private_nested_name": deep_leaf});
        deep_other = serde_json::json!({"a_private_nested_name": deep_other});
    }
    let mut deep_stored = base.clone();
    deep_stored["format"]["tags"] = serde_json::json!({"chain": deep_leaf});
    let mut deep_held = base.clone();
    deep_held["format"]["tags"] = serde_json::json!({"chain": deep_other});
    let deep_comparison =
        super::compare_probe_documents(&deep_stored.to_string(), &deep_held.to_string())
            .expect("compare probes");
    assert!(!deep_comparison.same);
    assert!(!deep_comparison.differences.is_empty());
    for difference in &deep_comparison.differences {
        assert!(
            difference.path.chars().count() <= super::PROBE_PATH_MAX_CHARS,
            "{} is unbounded",
            difference.path
        );
        assert!(!difference.path.contains("a_private_nested_name"));
        assert!(!difference.path.contains("chain"));
    }
}

#[test]
fn held_probe_comparison_accepts_empty_chapters_but_detects_chapter_changes() {
    // Production file 1323 has no chapters. Its older scan omitted the
    // chapters key, while the held-source probe explicitly reports [].
    let scanned = r#"{"streams":[{"index":0,"codec_type":"video","codec_name":"h264","width":1920}],"format":{"duration":"3660.0"}}"#;
    let mut held: serde_json::Value = serde_json::from_str(scanned).expect("fixture");
    held["chapters"] = serde_json::json!([]);
    let without_chapters = held.to_string();
    assert!(probes_describe_same_input(scanned, &held.to_string()).expect("empty chapters"));
    assert!(probes_describe_same_input(&held.to_string(), scanned).expect("omitted chapters"));

    held["chapters"] = serde_json::json!([{
        "id": 0, "time_base": "1/1000", "start": 0, "end": 60000
    }]);
    let with_chapter = held.to_string();
    // Production file 2 has 24 chapters, but its old scan measured none.
    assert!(probes_describe_same_input(scanned, &with_chapter).expect("unmeasured chapters"));
    assert!(probes_describe_same_input(&with_chapter, scanned).expect("unmeasured chapters"));
    assert!(!probes_describe_same_input(&without_chapters, &with_chapter).expect("added chapter"));
    assert!(
        !probes_describe_same_input(&with_chapter, &without_chapters).expect("removed chapter")
    );
    held["chapters"][0]["end"] = serde_json::json!(61000);
    assert!(
        !probes_describe_same_input(&with_chapter, &held.to_string())
            .expect("changed chapter timing")
    );
    held["chapters"] = serde_json::json!(null);
    assert!(!probes_describe_same_input(scanned, &held.to_string()).expect("malformed chapters"));
}

#[test]
fn held_probe_comparison_ignores_descriptor_and_optional_schema_drift() {
    let scanned = r#"{"streams":[{"codec_type":"video","width":1920,"closed_captions":0,"film_grain":0,"refs":1}],"format":{"filename":"/media/a.mkv","duration":"60.0"}}"#;
    let held = r#"{"streams":[{"codec_type":"video","width":1920}],"format":{"filename":"/dev/fd/3","duration":"60.0"}}"#;
    assert!(probes_describe_same_input(scanned, held).expect("compare probes"));
    let replacement = held.replace("1920", "1280");
    assert!(!probes_describe_same_input(scanned, &replacement).expect("detect stale probe"));
    let reported_change = scanned.replace("\"refs\":1", "\"refs\":2");
    assert!(!probes_describe_same_input(scanned, &reported_change)
        .expect("compare reported codec facts"));
}

#[test]
fn channel_playback_repair_ignores_measured_optional_audio_report_omissions() {
    let scanned = r#"{
          "streams":[
            {"index":0,"codec_type":"video","codec_name":"hevc","width":3840,"height":2160},
            {"index":1,"codec_type":"audio","codec_name":"eac3","channels":6,
             "dmix_mode":"ltrt","loro_cmixlev":"-3.000000","loro_surmixlev":"-3.000000",
             "ltrt_cmixlev":"-3.000000","ltrt_surmixlev":"-3.000000",
             "mime_codec_string":"ec-3"}
          ],
          "format":{"filename":"/media/leave-the-world-behind.mkv","duration":"8460.000000"}
        }"#;
    let held = r#"{
          "streams":[
            {"index":0,"codec_type":"video","codec_name":"hevc","width":3840,"height":2160},
            {"index":1,"codec_type":"audio","codec_name":"eac3","channels":6}
          ],
          "format":{"filename":"/dev/fd/3","duration":"8460.000000"}
        }"#;

    assert!(
        probes_describe_same_input(scanned, held).expect("compare the measured schema drift"),
        "optional FFmpeg report availability is not a source replacement"
    );
    assert!(
        !probes_describe_same_input(scanned, &held.replace("3840", "1920"))
            .expect("changed geometry remains significant")
    );
    assert!(
        !probes_describe_same_input(scanned, &held.replace("\"index\":1", "\"index\":2"))
            .expect("changed stream identity remains significant")
    );
    let video_report = scanned.replace(
        "\"height\":2160",
        "\"height\":2160,\"mime_codec_string\":\"hvc1.2.4.L153.B0\"",
    );
    assert!(probes_describe_same_input(&video_report, held)
        .expect("MIME codec labels are optional for video as well as audio"));
}

#[test]
fn held_probe_comparison_accepts_added_video_mime_label_but_detects_media_changes() {
    // File 5405 was scanned before FFmpeg reported a video MIME label.
    // The held-descriptor probe adds avc1.640029 to the same H.264 bytes.
    let scanned = r#"{"streams":[{"index":0,"codec_type":"video","codec_name":"h264","profile":"High","width":1920,"height":1080,"level":41}],"format":{"duration":"5542.000000"}}"#;
    let held = scanned.replace(
        "\"level\":41",
        "\"level\":41,\"mime_codec_string\":\"avc1.640029\"",
    );
    assert!(probes_describe_same_input(scanned, &held).expect("compare probes"));
    assert!(probes_describe_same_input(&held, scanned).expect("compare probes"));
    for replacement in [
        held.replace("h264", "hevc"),
        held.replace("1920", "1280"),
        held.replace("\"index\":0", "\"index\":1"),
        held.replace("\"level\":41", "\"level\":40"),
        held.replace("5542.000000", "5543.000000"),
    ] {
        assert!(!probes_describe_same_input(scanned, &replacement).expect("compare probes"));
    }
    assert!(
        !probes_describe_same_input(&held, &held.replace("avc1.640029", "avc1.640028"))
            .expect("compare probes")
    );
}

#[test]
fn held_probe_comparison_accepts_measured_ffprobe_defaults_but_not_nondefaults() {
    let scanned = serde_json::json!({
        "format": {"duration": "7920.0"},
        "streams": [
            {"index": 0, "codec_type": "video", "codec_name": "hevc", "disposition": {"default": 1},
             "side_data_list": [{"side_data_type": "DOVI configuration record", "dv_profile": 8}]},
            {"index": 1, "codec_type": "audio", "codec_name": "truehd", "channels": 8, "disposition": {"default": 1}}
        ]
    });
    let mut held = scanned.clone();
    held["format"]["nb_stream_groups"] = serde_json::json!(0);
    held["streams"][0]["view_ids_available"] = serde_json::json!("");
    held["streams"][0]["view_pos_available"] = serde_json::json!("");
    held["streams"][0]["side_data_list"][0]["dv_md_compression"] = serde_json::json!("none");
    held["streams"][1]["initial_padding"] = serde_json::json!(0);
    held["streams"][1]["profile"] = serde_json::json!("Dolby TrueHD + Dolby Atmos");
    for stream in held["streams"].as_array_mut().expect("streams") {
        stream["disposition"]["multilayer"] = serde_json::json!(0);
        stream["disposition"]["non_diegetic"] = serde_json::json!(0);
    }
    let scanned_json = scanned.to_string();
    let held_json = held.to_string();
    assert!(probes_describe_same_input(&scanned_json, &held_json).expect("new probe schema"));
    assert!(probes_describe_same_input(&held_json, &scanned_json).expect("old probe schema"));
    for (pointer, value) in [
        ("/format/nb_stream_groups", serde_json::json!(1)),
        ("/streams/0/view_ids_available", serde_json::json!("1")),
        ("/streams/0/disposition/multilayer", serde_json::json!(1)),
        ("/streams/0/disposition/non_diegetic", serde_json::json!(1)),
        (
            "/streams/0/side_data_list/0/dv_md_compression",
            serde_json::json!("limited"),
        ),
        (
            "/streams/0/side_data_list/0/dv_profile",
            serde_json::json!(5),
        ),
        ("/streams/1/initial_padding", serde_json::json!(1024)),
        (
            "/streams/1/profile",
            serde_json::json!("unrecognized profile"),
        ),
        ("/streams/1/channels", serde_json::json!(6)),
    ] {
        let mut changed = held.clone();
        *changed.pointer_mut(pointer).expect("measured field") = value;
        assert!(
            !probes_describe_same_input(&scanned_json, &changed.to_string())
                .expect("changed media"),
            "{pointer}"
        );
    }
}

/// A start error is withheld from the client when it names a server file. The
/// differences this comparison renders are safe to show, so each is recognised,
/// and a pathname built from the same words is not.
#[test]
fn only_a_rendered_probe_difference_is_recognised_as_one() {
    let document = |width: u32, title: &str, language: &str| {
        serde_json::json!({
            "streams": [{
                "index": 0,
                "width": width,
                "surprise": title,
                "tags": { "title": title, "language": language },
            }],
        })
        .to_string()
    };
    let comparison =
        super::compare_probe_documents(&document(1920, "a", "eng"), &document(1280, "b", "fra"))
            .expect("comparison");
    assert!(!comparison.differences.is_empty());
    let rendered = comparison.rendered_differences();
    for (difference, shown) in comparison.differences.iter().zip(rendered.split(", ")) {
        assert_eq!(
            super::leading_rendered_probe_path(shown),
            Some(difference.path.len()),
            "{shown}"
        );
    }
    for other in [
        "/srv/media/Film.mkv value",
        "/streams/0/Film.mkv value",
        "/original/300 Rise.mkv: denied",
        "/programs/24 Season 1/e1.mkv: denied",
        "/streams//width value",
        "/streams/0/width",
        "width value",
    ] {
        assert_eq!(super::leading_rendered_probe_path(other), None, "{other}");
    }
}
