use super::*;
use crate::fmp4::{
    copy_video_init_contract_sha256, FiniteSegmenterLimits, FragmentReader, FragmentReaderBounds,
    MergeMemoryLimits, Unit,
};
use crate::segplan::{self, FragmentIndex, IndexRow, SourceIdentity, TrackDurations};
use sha2::{Digest, Sha256};
use std::sync::Mutex;

#[derive(Default)]
struct Record {
    segments: Mutex<Vec<(u32, Vec<u8>)>>,
    complete: AtomicBool,
}

impl Sink for Record {
    async fn materialize(&self, entry: u32, bytes: Vec<u8>) -> io::Result<()> {
        self.segments.lock().unwrap().push((entry, bytes));
        Ok(())
    }

    async fn completed_output(&self) {
        self.complete.store(true, Ordering::Relaxed);
    }
}

struct Fixture {
    plan: SegmentPlan,
    index: FragmentIndex,
    source: SourceIdentity,
    contract: [u8; 64],
    policy: CutPolicy,
    feed: Vec<u8>,
    memory: GenerationMemoryLimits,
}

impl Fixture {
    fn new() -> Self {
        crate::testfixtures::require_ffmpeg();
        let mut reader = FragmentReader::new();
        reader.push(&crate::testfixtures::video_only_pipe("h264"));
        let Some(Unit::Init(init)) = reader.next_unit().unwrap() else {
            panic!("video-only fixture init");
        };
        let timescale = init.video().unwrap().timescale;
        let mut rows = Vec::new();
        while let Some(Unit::Fragment(fragment)) = reader.next_unit().unwrap() {
            rows.push(IndexRow::from_fragment(&fragment, &init).unwrap());
        }
        let metadata = std::fs::metadata(crate::testfixtures::source("h264")).unwrap();
        let mtime = metadata
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let source = SourceIdentity::new(
            metadata.len(),
            i64::try_from(mtime.as_millis()).unwrap(),
            segplan::argv_fingerprint(&[
                "-c:v".into(),
                "copy".into(),
                format!(
                    "--plurx-copy-landing-clock={}",
                    segplan::COPY_LANDING_CLOCK_REVISION
                ),
            ]),
        );
        let mut index = FragmentIndex::new(
            timescale,
            rows,
            hex::encode(Sha256::digest(&init.bytes)),
            source.clone(),
        );
        index.promotion.indexed_hdr10_metadata = true;
        let last = index.rows.last().unwrap();
        let video_ms = (last.dts + last.duration) * 1000 / u64::from(timescale);
        let policy = CutPolicy::new(1, 1, 4 * 1024 * 1024, 2, timescale);
        let plan = segplan::plan_copy(
            &index,
            &policy,
            &TrackDurations {
                video_ms: i64::try_from(video_ms).unwrap(),
                audio_ms: i64::try_from(video_ms).unwrap(),
                audio_bits_per_second: 256_000,
            },
        );
        assert!(plan.len() >= 3);
        let parser = vod_generation::copy_parser_input_bytes(&plan);
        let retained_fragments = 64;
        let memory = GenerationMemoryLimits {
            reader: FragmentReaderBounds {
                buffer_bytes: parser,
                unit_bytes: parser,
                max_tracks: 8,
                max_runs: 64,
                max_samples: 4096,
            },
            read_chunk_bytes: 4096,
            retained_fragment_memory_bytes: 16 * 1024 * 1024,
            retained_fragments,
            init_memory_bytes: 1024 * 1024,
            segmenter: FiniteSegmenterLimits {
                merge: MergeMemoryLimits {
                    workspace_bytes: 1024 * 1024,
                    output_bytes: 1024 * 1024,
                    max_tracks: 8,
                    max_samples: 4096,
                },
                prefix_memory_bytes: 1024 * 1024,
                split_memory_bytes: 4 * 1024 * 1024,
                published_batch_bytes: 1024 * 1024,
                retained_fragments,
            },
        };
        Self {
            plan,
            index,
            source,
            contract: copy_video_init_contract_sha256(&init)
                .unwrap()
                .into_bytes()
                .try_into()
                .unwrap(),
            policy,
            feed: crate::testfixtures::pipe("h264"),
            memory,
        }
    }

    fn pump_plan(&self) -> io::Result<SoftwareAvcPumpPlan> {
        SoftwareAvcPumpPlan::new_indexed(
            IndexedAvc::new(
                self.plan.clone(),
                self.index.clone(),
                &self.source,
                self.contract,
                self.policy,
                self.memory,
            )?,
            4096,
            1024,
        )
    }

    async fn finite(&self, sink: &Record) -> Outcome {
        let plan = self.pump_plan().unwrap();
        assert_eq!(plan.start_entry(), 0);
        assert_eq!(plan.segment_count(), self.plan.len());
        assert!(plan.requested_heap_bytes().unwrap() >= self.index.requested_heap_bytes().unwrap());
        let memory = plan.memory();
        let PumpMode::Indexed(indexed) = plan.mode else {
            panic!("expected indexed pump");
        };
        let mut stream = std::io::Cursor::new(self.feed.as_slice());
        let mut init = read_avc_init(&mut stream, memory).await.unwrap();
        assert_eq!(stream.position(), init.bytes.len() as u64);
        let checked = indexed.with_init(&init).unwrap();
        assert_eq!(checked.identity().promotion, self.index.promotion);
        assert_eq!(
            checked.identity().muxer_init,
            checked.identity().served_init
        );
        let served_init = checked.identity().served_init_for(&init).unwrap();
        assert_eq!(served_init.bytes, init.bytes);
        let replay = replay_avc_init(&mut init, stream);
        run_bounded_indexed_avc(replay, checked, sink, "finite-indexed-fixture").await
    }
}

#[tokio::test]
async fn finite_indexed_avc_matches_ordinary_copy_bytes_and_rejects_bad_row() {
    let mut fixture = Fixture::new();
    let mut reader = FragmentReader::new();
    reader.push(&fixture.feed);
    let Some(Unit::Init(init)) = reader.next_unit().unwrap() else {
        panic!("muxed fixture init");
    };
    assert!(init
        .tracks
        .iter()
        .any(|track| track.kind == crate::fmp4::TrackKind::Audio));
    let identity = InitIdentity::establish(&init, fixture.index.promotion.clone()).unwrap();
    let ordinary = Record::default();
    let outcome = vod_generation::run(
        fixture.feed.as_slice(),
        Generation {
            plan: fixture.plan.clone(),
            index: Some(fixture.index.clone()),
            landing_clock: None,
            encoded_audio_anchor: None,
            source_audio: None,
            copied_audio: None,
            encoded_frame_ticks: None,
            encoded_video_origin: None,
            identity,
            convert_dolby_vision: false,
            dv_refit: None,
            hdr10plus: None,
            hdr10plus_copy: None,
            retain_hevc_parameter_sets: false,
            start_entry: 0,
            policy: fixture.policy,
            parser_input_bytes: fixture.memory.reader.buffer_bytes,
        },
        &ordinary,
        "ordinary-indexed-fixture",
    )
    .await;
    assert!(
        matches!(outcome, Outcome::Ran { produced_through: Some(last) } if last as usize + 1 == fixture.plan.len()),
        "{outcome:?}"
    );
    assert!(ordinary.complete.load(Ordering::Relaxed));

    let ordinary = ordinary.segments.into_inner().unwrap();
    for indexed_hdr10_metadata in [true, false] {
        fixture.index.promotion.indexed_hdr10_metadata = indexed_hdr10_metadata;
        let finite = Record::default();
        let outcome = fixture.finite(&finite).await;
        assert!(
            matches!(outcome, Outcome::Ran { produced_through: Some(last) } if last as usize + 1 == fixture.plan.len()),
            "{outcome:?}"
        );
        assert!(finite.complete.load(Ordering::Relaxed));
        assert_eq!(finite.segments.into_inner().unwrap(), ordinary);
    }
    fixture.index.promotion.indexed_hdr10_metadata = true;

    // Pick a row beyond the initial match window. Earlier segments can be
    // accepted, but the entry owning this row must never reach the sink.
    let bad_row = fixture.index.rows.len() - 1;
    assert!(bad_row >= segplan::LANDING_WINDOW);
    let owner = fixture
        .plan
        .entries
        .iter()
        .rev()
        .find(|entry| {
            entry.kind == segplan::PlanEntryKind::Video
                && entry.start_ticks <= fixture.index.rows[bad_row].dts
        })
        .unwrap()
        .index;
    fixture.index.rows[bad_row].video_bytes -= 1;
    let finite = Record::default();
    let outcome = fixture.finite(&finite).await;
    assert!(
        matches!(outcome, Outcome::Failed(Failure::Landing(ref error)) if error.contains(&format!("row {bad_row}"))),
        "{outcome:?}"
    );
    let segments = finite.segments.into_inner().unwrap();
    assert!(!segments.is_empty());
    assert!(segments.iter().all(|(entry, _)| *entry < owner));
    assert!(!finite.complete.load(Ordering::Relaxed));
}

#[test]
fn finite_indexed_avc_refuses_mismatched_partitions_and_source_recipe() {
    let mut fixture = Fixture::new();
    let valid = fixture.memory;
    fixture.memory.reader.buffer_bytes += 1;
    assert!(
        matches!(fixture.pump_plan(), Err(error) if error.to_string().contains("parser partition"))
    );
    fixture.memory = valid;
    fixture.memory.retained_fragment_memory_bytes /= 4;
    assert!(
        matches!(fixture.pump_plan(), Err(error) if error.to_string().contains("retention partition"))
    );
    fixture.memory = valid;
    fixture.source.mtime_ms += 1;
    assert!(
        matches!(fixture.pump_plan(), Err(error) if error.to_string().contains("source recipe"))
    );
    fixture.source.mtime_ms -= 1;
    assert!(fixture.pump_plan().is_ok());
    fixture.index.promotion.strip_dolby_vision = true;
    assert!(fixture.pump_plan().is_err());
    fixture.index.promotion.strip_dolby_vision = false;
    fixture.index.promotion.hdr10_sei.push(vec![1]);
    assert!(fixture.pump_plan().is_err());
}
