use super::*;
use crate::fmp4::{FragmentReader, Unit};
use crate::testfixtures;

/// An ST 2094-40 application 4 message with one processing window, written
/// field by field from the standard's syntax. `tag` is stored in the first
/// maxscl component and in average_maxrgb, so a decoder that parses the
/// message reports which picture it came from.
fn st2094_40(tag: u32) -> Vec<u8> {
    let mut bits = BitWriter::default();
    bits.put(0xB5, 8); // itu_t_t35_country_code
    bits.put(0x003C, 16); // itu_t_t35_terminal_provider_code
    bits.put(0x0001, 16); // itu_t_t35_terminal_provider_oriented_code
    bits.put(4, 8); // application_identifier
    bits.put(1, 8); // application_version
    bits.put(1, 2); // num_windows
    bits.put(1000, 27); // targeted_system_display_maximum_luminance
    bits.put(0, 1); // targeted_system_display_actual_peak_luminance_flag
    for component in [tag, 50_000, 40_000] {
        bits.put(component, 17); // maxscl[w][i]
    }
    bits.put(tag, 17); // average_maxrgb
    bits.put(2, 4); // num_distribution_maxrgb_percentiles
    for (percentage, percentile) in [(1, 100), (99, 90_000)] {
        bits.put(percentage, 7);
        bits.put(percentile, 17);
    }
    bits.put(0, 10); // fraction_bright_pixels
    bits.put(0, 1); // mastering_display_actual_peak_luminance_flag
    bits.put(0, 1); // tone_mapping_flag
    bits.put(0, 1); // color_saturation_mapping_flag
    bits.finish()
}

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    used: u32,
}

impl BitWriter {
    fn put(&mut self, value: u32, width: u32) {
        for bit in (0..width).rev() {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            let last = self.bytes.last_mut().expect("a byte was pushed");
            *last |= (((value >> bit) & 1) as u8) << (7 - self.used % 8);
            self.used += 1;
        }
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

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
