use super::*;

/// x265, `repeat-headers=1`: every keyframe carries the VPS, SPS and PPS of
/// the `hvcC`.
const REPEATED: &[u8] =
    include_bytes!("../../tests/fixtures/hevc-configuration/x265-repeated-headers.tap.mp4");

/// The fixture's init, its opening fragment, and its PPS.
fn stream() -> (Init, Fragment, Vec<u8>) {
    let mut reader = FragmentReader::new();
    reader.push(REPEATED);
    let Some(Unit::Init(init)) = reader.next_unit().expect("init") else {
        panic!("the fixture opens with its init");
    };
    let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("fragment") else {
        panic!("a fragment follows");
    };
    let pps = sets_of(&init, &fragment)
        .into_iter()
        .find(|nal| hevc_nal_type(nal) == Some(PPS))
        .expect("the keyframe carries its PPS");
    (init, fragment, pps)
}

/// The same PPS id with other contents.
fn redefined(pps: &[u8]) -> Vec<u8> {
    let mut other = pps.to_vec();
    // Not the last byte: a set's trailing zero bytes are not part of it.
    let at = other.len() - 2;
    other[at] ^= 0x40;
    assert_eq!(parameter_set_id(&other), parameter_set_id(pps));
    other
}

fn first_sample(init: &Init, fragment: &Fragment) -> Vec<u8> {
    first_video_sample(fragment, init.video().expect("video"))
        .expect("a sample")
        .to_vec()
}

fn sets_of(init: &Init, fragment: &Fragment) -> Vec<Vec<u8>> {
    let length_size = init.video().expect("video").nal_length_size;
    hevc_parameter_set_nals(&first_sample(init, fragment), length_size)
        .into_iter()
        .map(<[u8]>::to_vec)
        .collect()
}

/// `fragment` with `own` in place of its keyframe's set of that type, or with
/// no parameter set at all.
fn entry(init: &Init, fragment: &Fragment, own: Option<&[u8]>) -> Fragment {
    let video = init.video().expect("video");
    let mut out = fragment.clone();
    let mut first = true;
    rewrite_video_samples(&mut out, &init.tracks, video.id, |sample| {
        if !std::mem::take(&mut first) {
            return Ok(sample.to_vec());
        }
        let mut bytes = Vec::new();
        for nal in length_prefixed_nals(sample, video.nal_length_size) {
            match (hevc_nal_type(nal), own) {
                (kind, Some(own)) if kind == hevc_nal_type(own) => {
                    append_framed_nal(&mut bytes, own, video.nal_length_size)?
                }
                (Some(VPS..=PPS), None) => {}
                _ => append_framed_nal(&mut bytes, nal, video.nal_length_size)?,
            }
        }
        Ok(bytes)
    })
    .expect("the keyframe is rewritten");
    out
}

fn scan(init: &Init, fragments: &[&Fragment]) -> HevcEntrySets {
    let mut scan = HevcEntrySetsScan::new(init).expect("a readable hvcC");
    for fragment in fragments {
        scan.row(init, fragment).expect("a readable row");
    }
    scan.finish()
}

#[test]
fn alternating_picture_sets_share_definitions_and_bound_the_scan() {
    let (init, fragment, first) = stream();
    let second = entry(&init, &fragment, Some(&redefined(&first)));
    let mut scan = HevcEntrySetsScan::new(&init).unwrap();
    let initial = scan.state.active.len();
    for row in 0..100 {
        scan.row(&init, if row % 2 == 0 { &second } else { &fragment })
            .unwrap();
    }
    assert_eq!(scan.definitions.len(), initial + 1);
    assert_eq!(scan.states.len(), 100);
    // Repeated states still cost references, even for a fully self-contained film.
    scan.remaining = 0;
    assert!(matches!(
        scan.row(&init, &second),
        Err(Fmp4Error::Unsupported(_))
    ));
    assert_eq!(scan.states.len(), 100);
    assert!(scan.finish().is_empty());
}

#[test]
fn a_planned_generation_writes_the_pps_in_force_at_its_row() {
    let (init, fragment, first) = stream();
    let second = redefined(&first);
    let bare = entry(&init, &fragment, None);
    let own = entry(&init, &fragment, Some(&second));
    let film = [&fragment, &bare, &own, &bare, &bare];
    let table = scan(&init, &film);
    assert!(!table.is_empty());
    // Any order: a generation starts where the viewer asks.
    for row in [4, 1, 3, 0, 2] {
        let mut served = film[row].clone();
        let changed = table.fill(&init, &mut served, row).expect("filled");
        assert_eq!(changed, matches!(row, 1 | 3 | 4), "row {row}");
        if !changed {
            assert_eq!(served.bytes, film[row].bytes, "row {row} is untouched");
            continue;
        }
        // Only the PPS changes in this film, so only it is written.
        let expected = if row == 1 { &first } else { &second };
        assert_eq!(sets_of(&init, &served), vec![expected.clone()], "row {row}");
        // Everything else is where it was.
        let written = first_sample(&init, &served);
        let before = first_sample(&init, film[row]);
        assert!(written.ends_with(&before));
        assert_eq!(
            served.track(init.video().unwrap().id).unwrap().byte_len(),
            film[row]
                .track(init.video().unwrap().id)
                .unwrap()
                .byte_len()
                + written.len()
                - before.len()
        );
    }
}

#[test]
fn a_film_that_plays_today_gets_no_sets() {
    let (init, fragment, first) = stream();
    let bare = entry(&init, &fragment, None);
    let own = entry(&init, &fragment, Some(&redefined(&first)));
    // Bare keyframes beside sets that never change, then changing sets that
    // every keyframe carries.
    for film in [vec![&fragment, &bare, &fragment], vec![&fragment, &own]] {
        assert!(scan(&init, &film).is_empty());
        let mut sets = HevcActiveSets::new(&init, true).expect("a readable hvcC");
        for original in film {
            let mut served = original.clone();
            assert!(!sets.fill(&init, &mut served, false).expect("filled"));
            assert_eq!(served.bytes, original.bytes);
        }
    }
}

#[test]
fn an_empty_record_is_absent_from_the_stored_promotion() {
    let stored = serde_json::to_string(&PromotionInputs::default()).expect("json");
    assert!(!stored.contains("entry_sets"), "{stored}");
    let (init, fragment, first) = stream();
    let bare = entry(&init, &fragment, None);
    let own = entry(&init, &fragment, Some(&redefined(&first)));
    let inputs = PromotionInputs {
        entry_sets: scan(&init, &[&fragment, &own, &bare]),
        ..Default::default()
    };
    assert!(!inputs.is_empty());
    let stored = serde_json::to_string(&inputs).expect("json");
    assert_eq!(
        serde_json::from_str::<PromotionInputs>(&stored).expect("read back"),
        inputs
    );
}

#[test]
fn a_rolling_copy_writes_sets_once_it_knows_they_change() {
    let (init, fragment, first) = stream();
    let second = redefined(&first);
    let bare = entry(&init, &fragment, None);
    let own = entry(&init, &fragment, Some(&second));
    for film_varies in [false, true] {
        let mut sets = HevcActiveSets::new(&init, true).expect("a readable hvcC");
        let mut before = bare.clone();
        // Before the change, only the census can say that one is coming.
        assert_eq!(
            sets.fill(&init, &mut before, film_varies).expect("filled"),
            film_varies
        );
        if film_varies {
            assert!(sets_of(&init, &before).contains(&first));
        }
        assert!(!sets.fill(&init, &mut own.clone(), film_varies).unwrap());
        let mut after = bare.clone();
        assert!(sets.fill(&init, &mut after, film_varies).expect("filled"));
        let written = sets_of(&init, &after);
        assert!(written.contains(&second) && !written.contains(&first));
    }
}

/// A copy that starts past the film's opening has not seen which sets are in
/// force. It writes none until the stream defines them, rather than the
/// sample entry's, which may be stale.
#[test]
fn a_rolling_copy_from_a_seek_writes_only_sets_it_has_seen() {
    let (init, fragment, first) = stream();
    let second = redefined(&first);
    let bare = entry(&init, &fragment, None);
    let own = entry(&init, &fragment, Some(&second));
    let mut sets = HevcActiveSets::new(&init, false).expect("a readable hvcC");
    let mut opening = bare.clone();
    assert!(!sets.fill(&init, &mut opening, true).expect("filled"));
    assert_eq!(opening.bytes, bare.bytes);
    assert!(!sets.fill(&init, &mut own.clone(), true).unwrap());
    let mut later = bare.clone();
    assert!(sets.fill(&init, &mut later, true).expect("filled"));
    assert!(sets_of(&init, &later).contains(&second));
}

/// The delimiter opens the access unit, and a PPS follows the SPS it is read
/// against.
#[test]
fn sets_follow_the_delimiter_and_the_samples_own_sps() {
    let frame = |nals: &[&[u8]]| {
        let mut out = Vec::new();
        for nal in nals {
            append_framed_nal(&mut out, nal, 4).expect("framed");
        }
        out
    };
    let (aud, vps, sps, pps) = (
        &[70u8, 1, 0x50][..],
        &[64u8, 1, 1][..],
        &[66u8, 1, 2][..],
        &[68u8, 1, 3][..],
    );
    let (sei, slice) = (&[78u8, 1, 4][..], &[38u8, 1, 5][..]);
    assert_eq!(
        sample_with_sets(&frame(&[aud, sps, sei, slice]), 4, &[vps, pps]).expect("written"),
        frame(&[aud, vps, sps, pps, sei, slice])
    );
    assert_eq!(
        sample_with_sets(&frame(&[sei, slice]), 4, &[vps, sps, pps]).expect("written"),
        frame(&[vps, sps, pps, sei, slice])
    );
    assert_eq!(
        sample_with_sets(&frame(&[aud, vps, sei, slice]), 4, &[sps, pps]).expect("written"),
        frame(&[aud, vps, sps, pps, sei, slice])
    );
}

/// A decoder that meets a redefined VPS drops the SPS and PPS it held, which
/// did not change, so a keyframe that gets the VPS gets them too.
#[test]
fn a_changing_vps_brings_the_sets_read_against_it() {
    let (init, fragment, _) = stream();
    let first = sets_of(&init, &fragment);
    let kinds: Vec<_> = first.iter().map(|nal| hevc_nal_type(nal)).collect();
    assert_eq!(kinds, [Some(VPS), Some(SPS), Some(PPS)]);
    let mut second = first.clone();
    second[0] = redefined(&first[0]);
    let bare = entry(&init, &fragment, None);
    let own = entry(&init, &fragment, Some(&second[0]));
    let film = [&fragment, &bare, &own, &bare];
    let table = scan(&init, &film);
    let mut rolling = HevcActiveSets::new(&init, true).expect("a readable hvcC");
    for (row, original) in film.into_iter().enumerate() {
        let mut planned = original.clone();
        table.fill(&init, &mut planned, row).expect("filled");
        let expected = if row < 2 { &first } else { &second };
        assert_eq!(&sets_of(&init, &planned), expected, "row {row}");
        let mut rolled = original.clone();
        rolling.fill(&init, &mut rolled, false).expect("filled");
        if row > 1 {
            assert_eq!(&sets_of(&init, &rolled), expected, "row {row}");
        }
    }
}

/// Bytes after a keyframe's last unit played before sets were written, so
/// they must not end the copy.
#[test]
fn a_keyframe_that_cannot_be_written_is_served_as_it_was_read() {
    let (init, fragment, first) = stream();
    let video = init.video().expect("video");
    let mut odd = entry(&init, &fragment, None);
    let mut opening = true;
    rewrite_video_samples(&mut odd, &init.tracks, video.id, |sample| {
        let mut bytes = sample.to_vec();
        if std::mem::take(&mut opening) {
            bytes.extend_from_slice(&[0, 0]);
        }
        Ok(bytes)
    })
    .expect("the keyframe is rewritten");
    let own = entry(&init, &fragment, Some(&redefined(&first)));
    let table = scan(
        &init,
        &[&fragment, &own, &entry(&init, &fragment, None), &odd],
    );
    assert!(!table.is_empty());
    let mut planned = odd.clone();
    assert!(!table.fill(&init, &mut planned, 3).expect("served"));
    assert_eq!(planned.bytes, odd.bytes);
    let mut rolling = HevcActiveSets::new(&init, true).expect("a readable hvcC");
    rolling.fill(&init, &mut own.clone(), true).expect("filled");
    let mut rolled = odd.clone();
    assert!(!rolling.fill(&init, &mut rolled, true).expect("served"));
    assert_eq!(rolled.bytes, odd.bytes);
}
