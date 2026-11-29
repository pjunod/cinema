use super::*;
use plurx_core::fmp4::{FragmentReader, Unit};
use plurx_core::segplan::packet_clock::SourcePictureObservation;
use plurx_core::testfixtures;
use plurx_core::transcode::hdr10plus_scan::GeneratedShot;

/// Three shots on the fixture's millisecond source clock, each its own
/// message.
fn generation(time_base: (u32, u32)) -> Arc<Hdr10PlusGeneration> {
    let shot = |first_pts, end_pts, tag| GeneratedShot {
        first_pts,
        end_pts,
        payload: testfixtures::st2094_40(tag),
    };
    Arc::new(Hdr10PlusGeneration {
        file_id: 1,
        size: 1,
        mtime: 1,
        version: plurx_core::transcode::hdr10plus_scan::HDR10PLUS_GENERATION_VERSION.into(),
        digest: String::new(),
        time_base,
        shots: vec![
            shot(0, 5_000, 1),
            shot(5_000, 7_500, 2),
            shot(7_500, 20_000, 3),
        ],
        failure: None,
    })
}

fn rolling_copy(kind: &str) -> (Init, Vec<Fragment>, Vec<SourcePictureObservation>) {
    let (stream, observed) = testfixtures::rolling_copy_with_picture_clock(kind, 3.0);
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
    (init.expect("init"), fragments, observed)
}

fn first_clock(
    init: &Init,
    fragments: &[Fragment],
    observed: &[SourcePictureObservation],
) -> CopiedPictureClock {
    let video = init.video().expect("video");
    let count = fragments[0].track(video.id).expect("video").sample_count();
    fmp4::video_splice::observe_copy_picture_timing(&fragments[0], init, &observed[..count])
        .expect("the first fragment binds")
}

/// Every sample of a real rolling copy, after a seek and across shot cuts,
/// carries the message of the shot its own source picture belongs to.
#[test]
fn every_rolling_sample_carries_its_source_pictures_generated_hdr10plus() {
    for kind in ["closed-gop", "open-gop"] {
        let (init, mut fragments, observed) = rolling_copy(kind);
        let clock = first_clock(&init, &fragments, &observed);
        let generation = generation(clock.source_tick());
        let (sender, receiver) = report();
        let mut writer = RollingGeneratedHdr10Plus::new(Arc::clone(&generation), sender);
        assert!(writer.needs_clock());
        writer.bind(clock);
        for fragment in &mut fragments {
            writer.write(fragment, &init);
            // Written is not yet published: the start may not claim it.
            assert_eq!(*receiver.borrow(), RollingHdr10PlusState::Pending, "{kind}");
        }
        writer.published();
        assert_eq!(
            *receiver.borrow(),
            RollingHdr10PlusState::Carrying,
            "{kind}"
        );
        let video = init.video().expect("video");
        let mut index = 0;
        let mut shots_seen = std::collections::BTreeSet::new();
        for fragment in &fragments {
            for (_, bytes) in fragment.samples_with_bytes(video.id) {
                let message = fmp4::sample_st2094_40(bytes.expect("sample"), 4)
                    .expect("parses")
                    .expect("every sample carries a message");
                let expected =
                    crate::hdr10plus_copy_serving::payload_at(&generation, observed[index].pts)
                        .expect("the picture is inside a shot");
                assert_eq!(&message[..], &expected[..], "{kind} sample {index}");
                shots_seen.insert(expected.to_vec());
                index += 1;
            }
        }
        assert_eq!(index, observed.len());
        // Starting at 3 s, the copy crosses both later cuts.
        assert_eq!(shots_seen.len(), 3, "{kind}");
    }
}

/// A fragment that does not follow the last one written stops the writer
/// for good, leaving it and every later fragment as plain HDR10.
#[test]
fn a_gap_in_the_decode_clock_stops_generated_hdr10plus() {
    let (init, mut fragments, observed) = rolling_copy("closed-gop");
    let clock = first_clock(&init, &fragments, &observed);
    let (sender, receiver) = report();
    let mut writer = RollingGeneratedHdr10Plus::new(generation(clock.source_tick()), sender);
    writer.bind(clock);
    writer.write(&mut fragments[0], &init);
    writer.published();
    assert_eq!(*receiver.borrow(), RollingHdr10PlusState::Carrying);
    let skipped = fragments[2].bytes.clone();
    writer.write(&mut fragments[2], &init);
    assert_eq!(fragments[2].bytes, skipped);
    assert_eq!(
        *receiver.borrow(),
        RollingHdr10PlusState::NotCarried("hdr10plus_decode_gap")
    );
    let later = fragments[3].bytes.clone();
    writer.write(&mut fragments[3], &init);
    assert_eq!(fragments[3].bytes, later);
}

/// A scan in another time base than the copied pictures is never used, and
/// the start reports it not carried.
#[tokio::test]
async fn a_scan_in_another_time_base_is_not_carried() {
    let (init, mut fragments, observed) = rolling_copy("closed-gop");
    let clock = first_clock(&init, &fragments, &observed);
    let (sender, receiver) = report();
    let mut writer = RollingGeneratedHdr10Plus::new(generation((1, 90_000)), sender);
    writer.bind(clock);
    let untouched = fragments[0].bytes.clone();
    writer.write(&mut fragments[0], &init);
    assert_eq!(fragments[0].bytes, untouched);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
    assert!(!carried_by(receiver, deadline).await);
}

/// A start waits for the first fragment's outcome, and a pending one at the
/// deadline reads as not carried.
#[tokio::test]
async fn the_start_reports_carried_only_once_the_first_fragment_is() {
    let (_sender, pending) = report();
    let soon = tokio::time::Instant::now() + std::time::Duration::from_millis(20);
    assert!(!carried_by(pending, soon).await);
    let (sender, receiver) = report();
    sender.send_replace(RollingHdr10PlusState::Carrying);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
    assert!(carried_by(receiver, deadline).await);
}

/// A copy that stops before anything it wrote is published is never
/// claimed, even if a later segment lands.
#[test]
fn a_copy_stopped_before_publishing_is_never_claimed() {
    let (init, mut fragments, observed) = rolling_copy("closed-gop");
    let clock = first_clock(&init, &fragments, &observed);
    let (sender, receiver) = report();
    let mut writer = RollingGeneratedHdr10Plus::new(generation(clock.source_tick()), sender);
    writer.bind(clock);
    writer.write(&mut fragments[0], &init);
    writer.write(&mut fragments[2], &init);
    writer.published();
    assert_eq!(
        *receiver.borrow(),
        RollingHdr10PlusState::NotCarried("hdr10plus_decode_gap")
    );
}

/// The HDR10+ fixture's carriage for a re-encode from `seek_ms` on a
/// `rate` grid, reading the fixture itself.
fn carriage(seek_ms: i64, rate: (u32, u32)) -> RollingCarriage {
    let source = testfixtures::hdr10plus_source();
    RollingCarriage {
        program: std::path::PathBuf::from(testfixtures::ffmpeg()),
        input: source.to_string_lossy().into_owned(),
        runtime_cache: std::env::temp_dir(),
        codec: plurx_core::transcode::vod_hdr10plus::Hdr10PlusCodec::Hevc,
        stream: 0,
        seek_ms,
        format_start_seconds: testfixtures::format_start_seconds(&source),
        rate,
        cancel: tokio_util::sync::CancellationToken::new(),
    }
}

/// Every source picture's message, by presentation time; the fixture tags
/// each with its own time.
fn source_messages() -> std::collections::BTreeMap<i64, Vec<u8>> {
    let bytes = std::fs::read(testfixtures::hdr10plus_source()).expect("fixture");
    let mut reader = FragmentReader::new();
    reader.push(&bytes);
    let mut init = None;
    let mut messages = std::collections::BTreeMap::new();
    while let Some(unit) = reader.next_unit().expect("fixture parses") {
        match unit {
            Unit::Init(parsed) => init = Some(parsed),
            Unit::Fragment(fragment) => {
                let video = init.as_ref().and_then(|init| init.video()).expect("video");
                let track = fragment.track(video.id).expect("video");
                let mut dts = track.base_decode_time as i64;
                for (sample, bytes) in fragment.samples_with_bytes(video.id) {
                    let message = fmp4::sample_st2094_40(bytes.expect("sample"), 4)
                        .expect("parses")
                        .expect("tagged");
                    messages.insert(dts + sample.cto, message);
                    dts += i64::from(sample.duration);
                }
            }
            Unit::Trailer => {}
        }
    }
    messages
}

/// A real rolling re-encode of an HDR10+ title after a seek, written by the
/// carried writer with real reads of its source: the k-th output picture, in
/// presentation order, carries the message of the k-th source picture the
/// seek kept, and the start may claim it once a segment is published.
#[tokio::test]
async fn a_rolling_reencode_carries_each_shown_pictures_own_hdr10plus() {
    testfixtures::require_ffmpeg();
    let messages = source_messages();
    let (init, mut fragments) = parse(&testfixtures::rolling_hdr10plus_reencode(3.0, None));
    let (sender, receiver) = report();
    let mut writer = RollingCarriedHdr10Plus::new(carriage(3_000, (24, 1)), sender);
    for fragment in &mut fragments {
        writer.write(fragment, &init).await;
        assert!(!writer.stopped, "{:?}", *receiver.borrow());
    }
    assert_eq!(*receiver.borrow(), RollingHdr10PlusState::Pending);
    writer.published();
    assert_eq!(*receiver.borrow(), RollingHdr10PlusState::Carrying);
    let video = init.video().expect("video");
    let mut output = Vec::new();
    for fragment in &fragments {
        let track = fragment.track(video.id).expect("video");
        let mut dts = i128::from(track.base_decode_time);
        for (sample, bytes) in fragment.samples_with_bytes(video.id) {
            let message = fmp4::sample_st2094_40(bytes.expect("sample"), 4)
                .expect("parses")
                .expect("every picture carries a message");
            output.push((dts + i128::from(sample.cto), message));
            dts += i128::from(sample.duration);
        }
    }
    output.sort_by_key(|(pts, _)| *pts);
    let first_kept = messages
        .range(48_000..)
        .next()
        .map(|(pts, _)| *pts)
        .expect("a kept picture");
    let kept: Vec<_> = messages
        .range(first_kept..)
        .map(|(_, message)| message)
        .collect();
    assert!(output.len() > 24);
    for (index, (_, message)) in output.iter().enumerate() {
        assert_eq!(message, kept[index], "output picture {index}");
    }
}

/// A source the writer cannot read stops it before anything is written, and
/// the start never claims it.
#[tokio::test]
async fn an_unreadable_hdr10plus_source_is_never_claimed() {
    testfixtures::require_ffmpeg();
    let (init, mut fragments) = parse(&testfixtures::rolling_hdr10plus_reencode(3.0, None));
    let mut unreadable = carriage(3_000, (24, 1));
    unreadable.input = "/nonexistent/plurx-hdr10plus-source.mp4".into();
    let (sender, receiver) = report();
    let mut writer = RollingCarriedHdr10Plus::new(unreadable, sender);
    let untouched = fragments[0].bytes.clone();
    writer.write(&mut fragments[0], &init).await;
    assert_eq!(fragments[0].bytes, untouched);
    writer.published();
    assert_eq!(
        *receiver.borrow(),
        RollingHdr10PlusState::NotCarried("hdr10plus_rolling_read_failed")
    );
}

fn parse(stream: &[u8]) -> (Init, Vec<Fragment>) {
    let mut reader = FragmentReader::new();
    reader.push(stream);
    let mut init = None;
    let mut fragments = Vec::new();
    while let Some(unit) = reader.next_unit().expect("re-encode parses") {
        match unit {
            Unit::Init(parsed) => init = Some(parsed),
            Unit::Fragment(fragment) => fragments.push(fragment),
            Unit::Trailer => {}
        }
    }
    (init.expect("init"), fragments)
}

/// A re-create reads what a session's writer reports now: nothing before a
/// published segment, carried once one is, and nothing once the writer is
/// gone or has stopped.
#[test]
fn a_re_created_session_reports_its_writers_current_state() {
    let session = format!("hdr10plus-registry-{}", std::process::id());
    let (sender, receiver) = report();
    register(&session, &receiver, true);
    assert_eq!(current(&session), (false, false));
    sender.send_replace(RollingHdr10PlusState::Carrying);
    assert_eq!(current(&session), (true, true));
    sender.send_replace(RollingHdr10PlusState::NotCarried("hdr10plus_decode_gap"));
    assert_eq!(current(&session), (false, false));
    sender.send_replace(RollingHdr10PlusState::Carrying);
    drop(sender);
    assert_eq!(current(&session), (false, false), "the writer is gone");
}
