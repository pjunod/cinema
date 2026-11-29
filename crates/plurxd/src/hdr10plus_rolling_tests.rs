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
