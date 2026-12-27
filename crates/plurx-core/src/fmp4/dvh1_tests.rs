// Synthetic counterpart of FFmpeg 8's extracted dvh1 configuration.
fn dvh1_incomplete_fixture() -> (Init, Fragment) {
    dvh1_incomplete_fixture_with_sps(&[0x42, 1, 1])
}

fn dvh1_incomplete_fixture_with_sps(sps: &[u8]) -> (Init, Fragment) {
    let mut init = minimal_hvcc_dv_init();
    let fragment = fragment_with_first_video_sample(
        init.video().expect("fixture video track").id,
        length_prefixed_hevc_nals(&[
            &[0x40, 1, 0x0c],
            sps,
            &[0x44, 1, 0xc0],
            &[0x7c, 1, 0x19],
            &[0x26, 1, 0x80],
        ]),
    );
    promote_hevc_parameter_sets(&mut init, &fragment).expect("valid DV test fixture operation");
    set_dolby_vision_record(
        &mut init,
        &DolbyVisionRecord::new(5, 6, false, true, true, 0)
            .expect("valid DV test fixture operation"),
    )
    .expect("valid DV test fixture operation");
    let location = locate_hvcc(&init.bytes)
        .expect("valid fixture boxes")
        .expect("fixture hvcC");
    let at = location.ancestors[1].start + 4;
    init.bytes[at..at + 4].copy_from_slice(b"dvh1");
    for at in dvh1_array_offsets(&init) {
        init.bytes[at] &= 0x7f;
    }
    (init, fragment)
}

#[test]
fn dvh1_main10_depth_repair_requires_matching_opening_sps() {
    // Leading syntax of the Air P5 SPS, through the coded depth fields.
    let sps = hex::decode("420101022000000300b00000030000030096a001e020021c4d94")
        .expect("Main 10 SPS");
    let (mut init, opening) = dvh1_incomplete_fixture_with_sps(&sps);
    let location = locate_hvcc(&init.bytes)
        .expect("valid fixture boxes")
        .expect("fixture hvcC");
    let at = location.payload.start;
    init.bytes[at + 1] = (init.bytes[at + 1] & !31) | 2;
    init.bytes[at + 16] = 0xfd;
    init.bytes[at + 17] = 0xf8;
    init.bytes[at + 18] = 0xf8;

    let original = init.clone();
    let mut inputs = PromotionInputs::from_fragment(&opening, &init);
    let legacy = serde_json::to_value(&inputs).expect("legacy promotion inputs");
    assert!(legacy.get("repair_dvh1_depth").is_none());
    let mut legacy_init = original.clone();
    assert!(promote_from(&mut legacy_init, &inputs).expect("legacy completeness repair"));
    assert_eq!(legacy_init.bytes[at + 17..at + 19], [0xf8, 0xf8]);

    inputs.prove_dvh1_depth_repair(&init).expect("matching Main 10 proof");
    assert!(inputs.repair_dvh1_depth);
    let stored = serde_json::to_value(&inputs).expect("store proof");
    let restored: PromotionInputs = serde_json::from_value(stored).expect("reload proof");
    let mut expected = init.bytes.clone();
    for offset in dvh1_array_offsets(&init) {
        expected[offset] |= 0x80;
    }
    expected[at + 17] = 0xfa;
    expected[at + 18] = 0xfa;
    assert!(promote_from(&mut init, &restored).expect("matching M4 Air repair"));
    assert_eq!(init.bytes, expected);
    assert_ne!(
        copy_video_init_contract_sha256(&legacy_init).expect("legacy init contract"),
        copy_video_init_contract_sha256(&init).expect("repaired init contract"),
    );
    assert!(!promote_from(&mut init, &inputs).expect("idempotent repair"));

    let mut already_main10 = original.clone();
    already_main10.bytes[at + 17..at + 19].copy_from_slice(&[0xfa, 0xfa]);
    let mut healthy_inputs = PromotionInputs::from_fragment(&opening, &already_main10);
    healthy_inputs
        .prove_dvh1_depth_repair(&already_main10)
        .expect("already valid Main 10 proof");
    assert!(!healthy_inputs.repair_dvh1_depth);
    assert!(promote_from(&mut already_main10, &healthy_inputs).expect("completeness only"));
    assert_eq!(already_main10.bytes, init.bytes);

    let mut unchanged = original.clone();
    inputs.dvh1_parameter_sets[1][2] ^= 1;
    assert!(promote_from(&mut unchanged, &inputs).is_err());
    assert!(inputs.prove_dvh1_depth_repair(&original).is_err());
    assert!(!inputs.repair_dvh1_depth);
    assert_eq!(unchanged.bytes, original.bytes);
}

fn dvh1_array_offsets(init: &Init) -> Vec<usize> {
    let location = locate_hvcc(&init.bytes)
        .expect("valid fixture boxes")
        .expect("fixture hvcC");
    let mut pos = location.payload.start + 23;
    let mut offsets = Vec::new();
    for _ in 0..init.bytes[location.payload.start + 22] {
        if matches!(init.bytes[pos] & 0x3f, 32..=34) {
            offsets.push(pos);
        }
        let count = u16::from_be_bytes([init.bytes[pos + 1], init.bytes[pos + 2]]);
        pos += 3;
        for _ in 0..count {
            let len = u16::from_be_bytes([init.bytes[pos], init.bytes[pos + 1]]) as usize;
            pos += 2 + len;
        }
    }
    offsets
}

#[test]
fn dvh1_completeness_repairs_only_a_matching_authored_tuple() {
    let (original, fragment) = dvh1_incomplete_fixture();
    assert!(validate_hevc_decoder_configuration(&original).is_err());
    for mixed in [false, true] {
        let mut init = original.clone();
        if mixed {
            init.bytes[dvh1_array_offsets(&original)[0]] |= 0x80;
        }
        let before = init.bytes.clone();
        let offsets = dvh1_array_offsets(&init);
        assert!(promote_hevc_parameter_sets(&mut init, &fragment)
            .expect("valid DV test fixture operation"));
        validate_hevc_decoder_configuration(&init).expect("valid DV test fixture operation");
        let mut expected = before;
        for offset in offsets {
            expected[offset] |= 0x80;
        }
        assert_eq!(
            init.bytes, expected,
            "only completeness bits change, including DOVI bytes"
        );
        assert!(!promote_hevc_parameter_sets(&mut init, &fragment)
            .expect("valid DV test fixture operation"));
        let segment = merge(std::slice::from_ref(&fragment), &init, 1)
            .expect("valid DV test fixture operation");
        let mut reader = FragmentReader::new();
        reader.push(&init.bytes);
        reader.push(&segment.bytes);
        reader.next_unit().expect("valid DV test fixture operation");
        let Some(Unit::Fragment(served)) =
            reader.next_unit().expect("valid DV test fixture operation")
        else {
            panic!("fragment")
        };
        assert_eq!(
            first_video_sample(&served, init.video().expect("fixture video track"))
                .expect("valid DV test fixture operation"),
            length_prefixed_hevc_nals(&[&[0x7c, 1, 0x19], &[0x26, 1, 0x80]])
        );
        let kept = merge_retaining(std::slice::from_ref(&fragment), &init, 1, true)
            .expect("valid DV test fixture operation");
        let mut reader = FragmentReader::new();
        reader.push(&init.bytes);
        reader.push(&kept.bytes);
        reader.next_unit().expect("valid DV test fixture operation");
        let Some(Unit::Fragment(kept)) =
            reader.next_unit().expect("valid DV test fixture operation")
        else {
            panic!("fragment")
        };
        assert_eq!(
            first_video_sample(&kept, init.video().expect("fixture video track")),
            first_video_sample(&fragment, init.video().expect("fixture video track"))
        );
    }
}

#[test]
fn dvh1_completeness_rejects_missing_conflicting_or_malformed_evidence() {
    let (original, fragment) = dvh1_incomplete_fixture();
    let good = PromotionInputs::from_fragment(&fragment, &original);
    assert_eq!(good.dvh1_parameter_sets.len(), 3);
    let mut candidates = vec![Vec::new(), good.dvh1_parameter_sets[..2].to_vec()];
    let mut conflicting = good.dvh1_parameter_sets.clone();
    conflicting[1][2] ^= 1;
    candidates.push(conflicting);
    let mut extra = good.dvh1_parameter_sets.clone();
    extra.push(vec![0x44, 1, 0xff]);
    candidates.push(extra);
    for candidate in candidates {
        let mut init = original.clone();
        let _ = dvh1::complete(&mut init, &candidate);
        assert_eq!(init.bytes, original.bytes);
        assert!(validate_hevc_decoder_configuration(&init).is_err());
    }
    for corruption in [0, 1, 2] {
        let mut init = original.clone();
        let at = dvh1_array_offsets(&init)[0];
        match corruption {
            0 => init.bytes[at] = 33,       // declared type disagrees with NAL
            1 => init.bytes[at + 5] = 0x80, // forbidden NAL header
            _ => init.bytes[at + 3..at + 5].copy_from_slice(&u16::MAX.to_be_bytes()),
        }
        let before = init.bytes.clone();
        assert!(dvh1::complete(&mut init, &good.dvh1_parameter_sets).is_err());
        assert_eq!(init.bytes, before);
    }
    let mut malformed =
        first_video_sample(&fragment, original.video().expect("fixture video track"))
            .expect("valid DV test fixture operation")
            .to_vec();
    malformed.push(0); // a truncated next NAL cannot be ignored
    assert!(dvh1::capture(&original, &malformed, 4).is_err());
    let malformed = fragment_with_first_video_sample(
        original.video().expect("fixture video track").id,
        malformed,
    );
    let mut init = original.clone();
    assert!(promote_hevc_parameter_sets(&mut init, &malformed).is_err());
    let malformed_inputs = PromotionInputs::from_fragment(&malformed, &original);
    assert!(malformed_inputs.dvh1_parameter_sets_malformed);
    assert!(!good.matches_later_parameter_sets(&malformed_inputs));
    assert_eq!(init.bytes, original.bytes);
    for tag in [b"hvc1", b"hev1", b"dvhe"] {
        let mut init = original.clone();
        let at = locate_hvcc(&init.bytes)
            .expect("valid fixture boxes")
            .expect("fixture hvcC")
            .ancestors[1]
            .start
            + 4;
        init.bytes[at..at + 4].copy_from_slice(tag);
        let before = init.bytes.clone();
        assert!(!dvh1::complete(&mut init, &good.dvh1_parameter_sets)
            .expect("valid DV test fixture operation"));
        assert_eq!(init.bytes, before);
    }
}

#[test]
fn dvh1_completeness_survives_equivalent_descriptions_and_persisted_replay() {
    let (mut original, fragment) = dvh1_incomplete_fixture();
    duplicate_hevc_sample_entry(&mut original);
    append_trailing_zero_to_second_entry_pps(&mut original);
    let inputs = PromotionInputs::from_fragment(&fragment, &original);
    assert_eq!(inputs.dvh1_parameter_sets.len(), 3);
    let restored: PromotionInputs = serde_json::from_str(
        &serde_json::to_string(&inputs).expect("valid DV test fixture operation"),
    )
    .expect("valid DV test fixture operation");
    let mut live = original.clone();
    promote_hevc_parameter_sets(&mut live, &fragment).expect("valid DV test fixture operation");
    let mut planned = original.clone();
    promote_from(&mut planned, &restored).expect("valid DV test fixture operation");
    assert_eq!(planned.bytes, live.bytes);
    validate_hevc_decoder_configuration(&planned).expect("valid DV test fixture operation");
    assert_eq!(
        validate_hevc_sample_entries(&planned).expect("valid DV test fixture operation"),
        HevcSampleEntryLayout::Single
    );
    let mut legacy = serde_json::to_value(&inputs).expect("valid DV test fixture operation");
    legacy
        .as_object_mut()
        .expect("valid DV test fixture operation")
        .remove("dvh1_parameter_sets");
    let legacy: PromotionInputs =
        serde_json::from_value(legacy).expect("valid DV test fixture operation");
    assert!(legacy.dvh1_parameter_sets.is_empty());
    let mut unproved = original.clone();
    promote_from(&mut unproved, &legacy).expect("valid DV test fixture operation");
    assert!(validate_hevc_decoder_configuration(&unproved).is_err());
    let bare = fragment_with_first_video_sample(
        original.video().expect("fixture video track").id,
        length_prefixed_hevc_nals(&[&[0x26, 1, 0x80]]),
    );
    let absent = PromotionInputs::from_fragment(&bare, &original);
    assert!(inputs.matches_later_parameter_sets(&absent));
    assert_eq!(
        absent.dvh1_parameter_sets, inputs.dvh1_parameter_sets,
        "an opening that repeats nothing plays from the header's own sets"
    );
    assert!(
        !legacy.matches_later_parameter_sets(&inputs),
        "later evidence cannot bless a stored index that proved nothing"
    );
    let mut conflict = inputs.clone();
    conflict.dvh1_parameter_sets[0][2] ^= 1;
    assert!(!inputs.matches_later_parameter_sets(&conflict));
    let sample = length_prefixed_hevc_nals(&[
        &[0x44, 1, 0xc0, 0],
        &[0x40, 1, 0x0c],
        &[0x42, 1, 1],
        &[0x40, 1, 0x0c],
    ]);
    assert_eq!(
        dvh1::capture(&original, &sample, 4).expect("valid DV test fixture operation"),
        inputs.dvh1_parameter_sets
    );
}

#[test]
fn dvh1_completeness_accepts_parameter_sets_that_are_only_in_the_header() {
    let (original, repeating) = dvh1_incomplete_fixture();
    let video = original.video().expect("fixture video track").id;
    let picture_only = |extra: &[&[u8]]| {
        let mut nals = extra.to_vec();
        nals.extend([&[0x7c, 1, 0x19][..], &[0x26, 1, 0x80][..]]);
        fragment_with_first_video_sample(video, length_prefixed_hevc_nals(&nals))
    };
    let opening = picture_only(&[]);
    let mut expected = original.bytes.clone();
    for offset in dvh1_array_offsets(&original) {
        expected[offset] |= 0x80;
    }

    let mut live = original.clone();
    assert!(promote_hevc_parameter_sets(&mut live, &opening).expect("header-only repair"));
    validate_hevc_decoder_configuration(&live).expect("publishable init");
    assert_eq!(live.bytes, expected, "only completeness bits change");

    let inputs = PromotionInputs::from_fragment(&opening, &original);
    let restored: PromotionInputs =
        serde_json::from_str(&serde_json::to_string(&inputs).expect("store")).expect("reload");
    let mut planned = original.clone();
    promote_from(&mut planned, &restored).expect("persisted replay");
    assert_eq!(planned.bytes, live.bytes);

    // Later samples may repeat the same sets or none, and nothing else.
    for (later, accepted) in [
        (picture_only(&[]), true),
        (repeating, true),
        (picture_only(&[&[0x44, 1, 0xff]]), false),
    ] {
        let later = PromotionInputs::from_fragment(&later, &original);
        assert_eq!(inputs.matches_later_parameter_sets(&later), accepted);
    }

    // A partial or different opening definition is still a contradiction.
    for definition in [&[0x44, 1, 0xc0][..], &[0x44, 1, 0xff][..]] {
        let mut init = original.clone();
        assert!(promote_hevc_parameter_sets(&mut init, &picture_only(&[definition])).is_err());
        assert_eq!(init.bytes, original.bytes);
    }

    // A header that itself lacks a type has nothing to stand on.
    let mut headless = original.clone();
    let pps = *dvh1_array_offsets(&headless).last().expect("PPS array");
    headless.bytes[pps] = 33;
    let before = headless.bytes.clone();
    let _ = promote_hevc_parameter_sets(&mut headless, &opening);
    assert_eq!(headless.bytes, before);
    assert!(validate_hevc_decoder_configuration(&headless).is_err());
}

#[test]
#[ignore = "needs a private FFmpeg dvh1 capture; PLURX_DVH1_CAPTURE"]
fn captured_dvh1_completeness_preserves_dolby_vision_and_publishes() {
    let feed = std::fs::read(std::env::var("PLURX_DVH1_CAPTURE").expect("private capture path"))
        .expect("valid DV test fixture operation");
    let (original, fragments, _) = read_all(&feed);
    assert!(validate_hevc_decoder_configuration(&original).is_err());
    let dovi = dolby_vision_record(&original)
        .expect("valid DV test fixture operation")
        .expect("valid DV test fixture operation");
    assert_eq!(dovi.profile, 5);
    let mut inputs = PromotionInputs::from_fragment(&fragments[0], &original);
    assert_eq!(inputs.dvh1_parameter_sets.len(), 3);
    inputs
        .prove_dvh1_depth_repair(&original)
        .expect("prove depth from the capture");
    let mut init = original.clone();
    promote_from(&mut init, &inputs).expect("valid DV test fixture operation");
    validate_hevc_decoder_configuration(&init).expect("valid DV test fixture operation");
    if inputs.repair_dvh1_depth {
        assert_eq!(
            copy_video_sample_entry_facts(&init).expect("repaired copy facts").bit_depth,
            10
        );
    }
    assert_eq!(
        dolby_vision_record(&init).expect("valid DV test fixture operation"),
        Some(dovi)
    );
    let mut output = init.bytes.clone();
    for (n, fragment) in fragments.iter().enumerate() {
        let segment = merge(std::slice::from_ref(fragment), &init, n as u32 + 1)
            .expect("valid DV test fixture operation");
        output.extend(segment.bytes);
    }
    if let Ok(path) = std::env::var("PLURX_DVH1_REPAIRED") {
        std::fs::write(path, output).expect("valid DV test fixture operation");
    }
}

#[test]
fn rolling_dvh1_guard_checks_every_sample_and_strict_nal_framing() {
    let (mut init, opening) = dvh1_incomplete_fixture();
    promote_hevc_parameter_sets(&mut init, &opening).expect("repair fixture");
    let video = init.video().expect("video").id;
    let (_, fragments, _) = read_all(&pipe("open-gop"));
    let base = fragments[0].clone();
    let mut ambiguous = init.clone();
    let mut extra = ambiguous.video().expect("video").clone(); extra.id += 100;
    ambiguous.tracks.push(extra);
    assert!(validate_rolling_dvh1_fragment(&ambiguous, &base).is_err());
    let mut outside_mdat = base.clone();
    outside_mdat.tracks.iter_mut().find(|t| t.track_id == video).expect("video").runs[0].data_offset = 0;
    assert!(validate_rolling_dvh1_fragment(&init, &outside_mdat).is_err());
    assert!(base.track(video).expect("video").sample_count() > 1);
    for invalid in [false, true] {
        for nal in [vec![0x44, 1, 0xc1], vec![0x44], vec![0xc4, 1, 0xc0], vec![0x44, 0, 0xc0]] {
            let mut fragment = base.clone();
            let mut count = 0;
            rewrite_video_samples(&mut fragment, &init.tracks, video, |_| {
                count += 1;
                Ok(if invalid && count == 2 { length_prefixed_hevc_nals(&[&nal]) }
                   else { length_prefixed_hevc_nals(&[&[0x44, 1, 0xc0, 0], &[0x26, 1, 0x80]]) })
            }).expect("rewrite fixture");
            assert_eq!(validate_rolling_dvh1_fragment(&init, &fragment).is_err(), invalid);
        }
    }
    for bad in [vec![], vec![0], vec![0, 0, 0, 0], vec![0, 0, 0, 3, 0x26, 1]] {
        let mut fragment = base.clone();
        let mut count = 0;
        rewrite_video_samples(&mut fragment, &init.tracks, video, |_| {
            count += 1;
            Ok(if count == 2 { bad.clone() } else { length_prefixed_hevc_nals(&[&[0x26, 1, 0x80]]) })
        }).expect("rewrite fixture");
        assert!(validate_rolling_dvh1_fragment(&init, &fragment).is_err());
    }
    let mut absent = base;
    rewrite_video_samples(&mut absent, &init.tracks, video, |_| Ok(length_prefixed_hevc_nals(&[&[0x26, 1, 0x80]]))).expect("absent repeats");
    validate_rolling_dvh1_fragment(&init, &absent).expect("absent is safe");
    let moof = peek_box(&absent.bytes, 0).expect("moof").expect("moof");
    for (at, traf) in find_children(&absent.bytes, moof.header_len..moof.size, b"traf").expect("trafs") {
        let (tfhd_at, tfhd) = find_child(&absent.bytes, at.start+traf.header_len..at.start+traf.size, b"tfhd").expect("tfhd").expect("tfhd");
        let payload = tfhd_at.start+tfhd.header_len;
        if be_u32(&absent.bytes,payload+4)==video {
            // A description override is four bytes longer: reuse the default
            // duration slot in this synthetic tfhd to supply an invalid index.
            let flags=be_u32(&absent.bytes,payload);
            assert_eq!(flags & 1,0);
            assert!(tfhd.size >= tfhd.header_len+12);
            absent.bytes[payload..payload+4].copy_from_slice(&(flags|2).to_be_bytes());
            absent.bytes[payload+8..payload+12].copy_from_slice(&99u32.to_be_bytes());
            break;
        }
    }
    assert!(validate_rolling_dvh1_fragment(&init, &absent).is_err());
}

#[test]
fn rolling_dvh1_reader_rejects_replacement_init_after_arming() {
    let (init, fragments, _) = read_all(&pipe("open-gop"));
    let mut reader = FragmentReader::new();
    reader.push(&init.bytes);
    assert!(matches!(reader.next_unit().expect("first init"),Some(Unit::Init(_))));
    reader.reject_reinitialization();
    reader.push(&fragments[0].bytes);
    assert!(matches!(reader.next_unit().expect("first fragment"),Some(Unit::Fragment(_))));
    reader.push(&init.bytes);
    assert!(reader.next_unit().is_err());
}
