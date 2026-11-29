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

    assert_eq!(
        &**timeline
            .presenting_at(2002, 0)
            .expect("a well-formed test value"),
        &st2094_40(2)[..]
    );
    assert_eq!(
        &**timeline
            .presenting_at(2500, 1001)
            .expect("a well-formed test value"),
        &st2094_40(2)[..]
    );
    assert!(timeline.presenting_at(3100, 1001).is_none());
    assert!(timeline.presenting_at(1000, 1001).is_none());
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
    let mut seen = 0;
    for fragment in &fragments {
        seen += timeline
            .observe_fragment(fragment, &init, |time| {
                Ok(i64::try_from(time.presentation()).expect("a well-formed test value"))
            })
            .expect("a well-formed test value");
    }
    assert_eq!(seen as u64, written.carried);
    for (pts, payload) in &timeline.frames {
        assert_eq!(&**payload, &st2094_40(*pts as u32 % 100_000)[..]);
    }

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
