use super::*;
use crate::fmp4::{FragmentReader, Unit};
use crate::testfixtures;

use crate::testfixtures::st2094_40;

fn framed(nal: &[u8]) -> Vec<u8> {
    let mut out = (nal.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(nal);
    out
}

/// A prefix SEI NAL (layer 0, temporal ID 0) carrying `messages`.
fn sei(messages: &[(usize, Vec<u8>)]) -> Vec<u8> {
    encode_sei(&[PREFIX_SEI << 1, 1], messages)
}

/// An IDR_W_RADL slice: the header and a few body bytes are all a sample
/// rewrite looks at.
const SLICE: [u8; 5] = [19 << 1, 1, 0xAF, 0x12, 0x34];

/// Payload bytes that need emulation prevention once in an RBSP.
fn awkward_payload() -> Vec<u8> {
    let mut payload = st2094_40(7);
    payload.extend_from_slice(&[0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x03]);
    payload
}

#[test]
fn only_the_st_2094_40_registration_is_recognised() {
    assert!(is_st2094_40(&st2094_40(1)));
    let mut other_application = st2094_40(1);
    other_application[5] = 5;
    assert!(!is_st2094_40(&other_application));
    // ATSC A/53 captions share the country code and nothing else.
    assert!(!is_st2094_40(&[0xB5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34]));
    assert!(!is_st2094_40(&[0xB5, 0x00, 0x3C, 0x00, 0x01, 0x04]));
}

#[test]
fn a_samples_payload_is_read_back_through_emulation_prevention() {
    let payload = awkward_payload();
    let unregistered = (5, vec![0x42; 20]);
    let mut sample = framed(&sei(&[unregistered, (T35_PAYLOAD_TYPE, payload.clone())]));
    sample.extend(framed(&SLICE));
    assert_eq!(
        sample_st2094_40(&sample, 4).expect("a well-formed test value"),
        Some(payload)
    );

    let mut plain = framed(&sei(&[(5, vec![1; 16])]));
    plain.extend(framed(&SLICE));
    assert_eq!(
        sample_st2094_40(&plain, 4).expect("a well-formed test value"),
        None
    );
}

#[test]
fn two_different_messages_on_one_picture_are_refused() {
    let mut sample = framed(&sei(&[(T35_PAYLOAD_TYPE, st2094_40(1))]));
    sample.extend(framed(&sei(&[(T35_PAYLOAD_TYPE, st2094_40(2))])));
    sample.extend(framed(&SLICE));
    assert!(sample_st2094_40(&sample, 4).is_err());

    let mut repeated = framed(&sei(&[(T35_PAYLOAD_TYPE, st2094_40(1))]));
    repeated.extend(framed(&sei(&[(T35_PAYLOAD_TYPE, st2094_40(1))])));
    repeated.extend(framed(&SLICE));
    assert_eq!(
        sample_st2094_40(&repeated, 4).expect("a well-formed test value"),
        Some(st2094_40(1))
    );
}

#[test]
fn a_written_sample_carries_the_source_payload_before_its_slice_and_keeps_other_sei() {
    let encoder_guess = st2094_40(99);
    let unregistered = (5, vec![0x42; 20]);
    let vps = [32 << 1, 1, 0x0C];
    let mut sample = framed(&vps);
    sample.extend(framed(&sei(&[
        unregistered.clone(),
        (T35_PAYLOAD_TYPE, encoder_guess),
    ])));
    sample.extend(framed(&SLICE));

    let source = awkward_payload();
    let (written, replaced) =
        write_sample(&sample, 4, Some(&source)).expect("a well-formed test value");
    assert_eq!(replaced, 1);
    assert_eq!(
        sample_st2094_40(&written, 4).expect("a well-formed test value"),
        Some(source.clone())
    );

    let mut kinds = Vec::new();
    let mut bodies = Vec::new();
    visit_length_prefixed_hevc_nals(&written, 4, |framed, kind| {
        kinds.push(kind.expect("a well-formed test value"));
        bodies.push(framed[4..].to_vec());
    })
    .expect("a well-formed test value");
    assert_eq!(kinds, [32, PREFIX_SEI, PREFIX_SEI, 19]);
    assert_eq!(
        sei_messages(&bodies[1]).expect("a well-formed test value"),
        [unregistered]
    );
    assert_eq!(
        sei_messages(&bodies[2]).expect("a well-formed test value"),
        [(T35_PAYLOAD_TYPE, source)]
    );
    assert_eq!(bodies[3], SLICE);
}

#[test]
fn a_sample_with_no_source_payload_loses_the_encoders_message_and_gains_none() {
    let mut sample = framed(&sei(&[(T35_PAYLOAD_TYPE, st2094_40(3))]));
    sample.extend(framed(&SLICE));
    let (written, replaced) = write_sample(&sample, 4, None).expect("a well-formed test value");
    assert_eq!(replaced, 1);
    assert_eq!(written, framed(&SLICE));
}

fn payload_of(found: Option<&Arc<[u8]>>) -> Option<Vec<u8>> {
    found.map(|payload| payload.to_vec())
}

#[test]
fn the_timeline_answers_exact_instants_and_holds_only_within_its_limit() {
    let mut timeline = Hdr10PlusTimeline::new((1, 24_000));
    timeline
        .insert(1001, &st2094_40(1))
        .expect("a well-formed test value");
    timeline
        .insert(2002, &st2094_40(2))
        .expect("a well-formed test value");
    assert!(timeline.insert(2002, &st2094_40(3)).is_err());
    timeline
        .insert(2002, &st2094_40(2))
        .expect("a well-formed test value");
    // A picture with no payload is a picture, and its own payload is none.
    timeline.picture(3003);
    timeline.picture(2002);
    let frames = timeline.freeze();
    assert_eq!((frames.pictures(), frames.carrying()), (3, 2));

    assert_eq!(
        payload_of(frames.presenting_at(2002, 0)),
        Some(st2094_40(2))
    );
    assert_eq!(
        payload_of(frames.presenting_at(2500, 1001)),
        Some(st2094_40(2))
    );
    assert_eq!(payload_of(frames.presenting_at(3100, 1001)), None);
    assert_eq!(payload_of(frames.presenting_at(5000, 1001)), None);
    assert_eq!(payload_of(frames.presenting_at(1000, 1001)), None);
}

/// The `fps` filter's choice, on the cases that differ from "the latest
/// picture at or before": a picture just after a grid instant still rounds
/// onto it, a halfway picture rounds up, a rate change repeats and drops
/// pictures, and output before the first kept picture repeats it.
#[test]
fn a_rate_grid_frame_takes_the_picture_the_fps_filter_chose() {
    // Millisecond source times of a 24000/1001 title, as Matroska stores them.
    let mut timeline = Hdr10PlusTimeline::new((1, 1000));
    for (tag, pts) in [0, 42, 83, 125, 167, 209].into_iter().enumerate() {
        timeline
            .insert(pts, &st2094_40(tag as u32))
            .expect("a well-formed test value");
    }
    timeline.picture(250);
    let frames = timeline.freeze();
    let ntsc = (24_000, 1001);
    // 42 ms is past output frame 1 (41.708 ms) and still rounds onto it.
    let chosen: Vec<_> = (0..7)
        .map(|n| payload_of(frames.for_rate_grid(n, ntsc, 0)))
        .collect();
    let expected: Vec<_> = (0..6)
        .map(|tag| Some(st2094_40(tag)))
        .chain([None])
        .collect();
    assert_eq!(chosen, expected);
    // Past the last picture the filter keeps repeating it; it carries none.
    assert_eq!(payload_of(frames.for_rate_grid(40, ntsc, 0)), None);

    // Halving the rate (83.4 ms frames): 42, 83 and 125 ms all round onto
    // frame 1, so it shows the latest of them; 167 ms is frame 2.
    let half = (12_000, 1001);
    assert_eq!(
        payload_of(frames.for_rate_grid(1, half, 0)),
        Some(st2094_40(3))
    );
    assert_eq!(
        payload_of(frames.for_rate_grid(2, half, 0)),
        Some(st2094_40(4))
    );

    // Trimmed at 100 ms: frames before the first kept picture repeat it.
    assert_eq!(
        payload_of(frames.for_rate_grid(0, ntsc, 100)),
        Some(st2094_40(3))
    );
    assert_eq!(
        payload_of(frames.for_rate_grid(3, ntsc, 100)),
        Some(st2094_40(3))
    );
    assert_eq!(
        payload_of(frames.for_rate_grid(4, ntsc, 100)),
        Some(st2094_40(4))
    );
    assert_eq!(payload_of(frames.for_rate_grid(0, ntsc, 300)), None);
}

#[test]
fn an_annex_b_access_unit_yields_its_payload() {
    let payload = awkward_payload();
    let mut unit = vec![0, 0, 0, 1];
    unit.extend(sei(&[
        (5, vec![9; 18]),
        (T35_PAYLOAD_TYPE, payload.clone()),
    ]));
    unit.extend([0, 0, 1]);
    unit.extend(SLICE);
    assert_eq!(
        annexb_st2094_40(&unit).expect("a well-formed test value"),
        Some(payload)
    );
    let mut plain = vec![0, 0, 1];
    plain.extend(SLICE);
    assert_eq!(
        annexb_st2094_40(&plain).expect("a well-formed test value"),
        None
    );
}

fn read(stream: &[u8]) -> (Init, Vec<Fragment>) {
    let mut reader = FragmentReader::new();
    reader.push(stream);
    let mut init = None;
    let mut fragments = Vec::new();
    while let Some(unit) = reader.next_unit().expect("parsing the pipe") {
        match unit {
            Unit::Init(parsed) => init = Some(parsed),
            Unit::Fragment(fragment) => fragments.push(fragment),
            Unit::Trailer => {}
        }
    }
    (init.expect("the pipe carried an init"), fragments)
}

/// A real B-frame pipe, written with a payload naming each picture's
/// presentation time, then read back: every picture carries the payload for
/// its own instant, in presentation order rather than decode order, and
/// FFmpeg's own decoder parses each message to the value written.
#[test]
fn a_real_b_frame_pipe_carries_each_pictures_own_payload() {
    testfixtures::require_ffmpeg();
    let stream = testfixtures::pipe("open-gop");
    let (init, mut fragments) = read(&stream);
    let timescale = init.video().expect("a well-formed test value").timescale;
    let tag = |time: SampleTime| {
        u32::try_from(time.presentation()).expect("a well-formed test value") % 100_000
    };

    let mut written = Hdr10PlusWritten::default();
    for fragment in &mut fragments {
        let tally = write_st2094_40_fragment(fragment, &init, |time| {
            Ok(Some(Arc::from(st2094_40(tag(time)))))
        })
        .expect("a well-formed test value");
        written.carried += tally.carried;
        written.uncovered += tally.uncovered;
    }
    assert!(written.carried > 40);
    assert_eq!(written.uncovered, 0);

    let mut timeline = Hdr10PlusTimeline::new((1, timescale));
    for fragment in &fragments {
        let video = init.video().expect("a well-formed test value");
        let track = fragment.track(video.id).expect("a well-formed test value");
        let mut decode = track.base_decode_time;
        for (sample, bytes) in fragment.samples_with_bytes(video.id) {
            let pts = i64::try_from(decode).expect("a well-formed test value") + sample.cto;
            decode += u64::from(sample.duration);
            let bytes = bytes.expect("a well-formed test value");
            let payload = sample_st2094_40(bytes, video.nal_length_size)
                .expect("a well-formed test value")
                .expect("every picture was written a payload");
            assert_eq!(payload, st2094_40(pts as u32 % 100_000));
            timeline
                .insert(pts, &payload)
                .expect("a well-formed test value");
        }
    }
    assert_eq!(timeline.freeze().carrying() as u64, written.carried);

    // FFmpeg decodes the messages independently of this module.
    let mut rebuilt = init.bytes.clone();
    for fragment in &fragments {
        rebuilt.extend_from_slice(&fragment.bytes);
    }
    let path =
        testfixtures::fixture_dir().join(format!("hdr10plus-written-{}.mp4", std::process::id()));
    std::fs::write(&path, &rebuilt).expect("a well-formed test value");
    let probe = testfixtures::run(
        std::process::Command::new(testfixtures::ffprobe())
            .args(["-v", "error", "-select_streams", "v:0", "-show_frames"])
            .args(["-show_entries", "frame=pts:frame_side_data", "-of", "json"])
            .arg(&path),
    );
    std::fs::remove_file(&path).ok();
    let probe: serde_json::Value =
        serde_json::from_slice(&probe).expect("a well-formed test value");
    let frames = probe["frames"]
        .as_array()
        .expect("a well-formed test value");
    assert_eq!(frames.len() as u64, written.carried);
    for frame in frames {
        let pts = frame["pts"].as_i64().expect("a well-formed test value");
        let side = frame["side_data_list"]
            .as_array()
            .and_then(|list| {
                list.iter().find(|sd| {
                    sd["side_data_type"]
                        .as_str()
                        .is_some_and(|kind| kind.contains("2094-40"))
                })
            })
            .unwrap_or_else(|| panic!("frame at {pts} has no HDR10+ side data: {frame}"));
        let expected = format!("{}/100000", pts % 100_000);
        assert_eq!(
            side["average_maxrgb"].as_str(),
            Some(expected.as_str()),
            "{side}"
        );
    }
}

/// One AV1 OBU with a size field.
fn obu(kind: u8, payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() < 128, "a one-byte leb128 size");
    let mut out = vec![(kind << 3) | 0x02, payload.len() as u8];
    out.extend_from_slice(payload);
    out
}

#[test]
fn an_av1_metadata_obu_yields_its_payload_and_keeps_its_zero_bytes() {
    // A payload ending in zero bytes: only the trailing-bits byte is removed.
    let mut payload = st2094_40(5);
    payload.extend([0, 0]);
    let mut metadata = vec![4]; // metadata_type ITUT_T35
    metadata.extend_from_slice(&payload);
    metadata.push(0x80);
    let mut unit = obu(2, &[]); // temporal delimiter
    unit.extend(obu(5, &metadata));
    unit.extend(obu(6, &[0x10, 0x20, 0x30])); // a frame OBU
    assert_eq!(
        av1_st2094_40(&unit).expect("a well-formed test value"),
        Some(payload)
    );

    // HDR10 static metadata (type 1) and unrelated T.35 are not HDR10+.
    let mut cll = obu(5, &[1, 0x03, 0xE8, 0x01, 0x90, 0x80]);
    cll.extend(obu(6, &[1]));
    assert_eq!(av1_st2094_40(&cll).expect("a well-formed test value"), None);

    let mut misaligned = vec![4];
    misaligned.extend_from_slice(&st2094_40(5));
    misaligned.push(0x40);
    assert!(av1_st2094_40(&obu(5, &misaligned)).is_err());
}

/// Forgetting keeps the picture still showing at the cutoff, however long
/// it has been held.
#[test]
fn forgetting_keeps_the_picture_still_showing() {
    let mut timeline = Hdr10PlusTimeline::new((1, 1000));
    timeline
        .insert(0, &testfixtures::st2094_40(1))
        .expect("insert");
    timeline
        .insert(5_000, &testfixtures::st2094_40(2))
        .expect("insert");
    timeline.forget_before(3_000);
    let frames = timeline.frozen();
    assert_eq!(frames.pictures(), 2, "the 0 ms picture still shows at 3 s");
    timeline.forget_before(5_000);
    assert_eq!(timeline.frozen().pictures(), 1);
}
