//! Real indexed VOD through the plan writer, at the head and after a seek.
use super::*;
use crate::copy_analysis::CopyRecipe;
use crate::vodserve::tests::{media_file_at, synthetic_rendition};
use plurx_core::{fmp4::FragmentReader, store::SqliteStore, testfixtures};

#[tokio::test]
async fn indexed_local_vod_materializes_the_planned_head_and_seek_with_the_ordinary_writer() {
    testfixtures::require_ffmpeg();
    let root = crate::test_tempdir().expect("fixture root");
    let file = media_file_at(testfixtures::source("clean-cra"), 12_000);
    let db = root.path().join("catalogue.db");
    let store = SqliteStore::open(&db).expect("store");
    let connection = rusqlite::Connection::open(&db).expect("seed catalogue");
    connection.execute_batch(
            "INSERT INTO libraries (id,name,kind,paths,anime) VALUES (1,'Films','movies','[]',0);
             INSERT INTO items (id,library_id,kind,title,sort_title) VALUES (1,1,'movie','Film','Film');"
        ).expect("catalogue");
    connection
        .execute(
            "INSERT INTO files (id,item_id,path,size,mtime) VALUES (1,1,?1,?2,?3)",
            rusqlite::params![file.path.to_string_lossy(), file.size, file.mtime],
        )
        .expect("file");
    drop(connection);

    let video = CopyVideoOptions::new(false, false);
    let built = crate::fragindex::build(&file, video, root.path(), Duration::from_secs(90)).await;
    let crate::fragindex::IndexOutcome::Built(index) = built else {
        panic!("fixture index: {built:?}");
    };
    let mut reader = FragmentReader::new();
    reader.push(&testfixtures::video_only_pipe("clean-cra"));
    let Some(plurx_core::fmp4::Unit::Init(init)) = reader.next_unit().expect("canonical init")
    else {
        panic!("canonical init");
    };
    let contract = crate::copy_normalization::served_init_contract_sha256(&init, &index.promotion)
        .expect("sealed init contract");
    let serve = VodServe::new(root.path().join("outputs"), Arc::new(store));
    serve.set_source_identity(crate::source_custody::SourceIdentity {
        node_id: "fixture-node".to_owned(),
        boot_id: uuid::Uuid::new_v4(),
    });

    let policy = CutPolicy::new(3, 1, 48_000_000, 15, index.timescale);
    let recipe = CopyRecipe {
        video,
        audio_index: None,
        transcode_audio: false,
        audio_delivery: None,
    };
    let plan = plurx_core::segplan::plan_copy(&index, &policy, &recipe.tracks(&file));
    // Entry 0 is the title head, where the fixture's audio leads its
    // first video frame; entry 1 is a seek.
    for at in [0, 1] {
        let entry = plan.entry(at).expect("a planned video entry");
        let source = crate::fragment_index_cluster::open_source_playback_fence(&file, None)
            .await
            .expect("source fence");
        let scratch = root.path().join(format!("entry-{at}"));
        let mut rendition = synthetic_rendition(&scratch).await;
        let task = Arc::get_mut(&mut rendition).expect("owned test rendition");
        task.recipe.file = file.clone();
        task.recipe.video = video;
        task.recipe.aac = false;
        task.recipe.source_object_version = Some(source.object_version().into());
        task.recipe.copy_index_init_contract = Some(contract.clone());
        task.source = Some(source);
        task.policy = policy;
        task.timescale = plan.timescale;
        task.playlist = plan.playlist().into_bytes();
        task.publication_versions = StdMutex::new(vec![None; plan.len()]);
        task.manifest = Mutex::new(Manifest::new(plan.clone()));
        task.plan = plan.clone();
        task.index = Some((*index).clone());
        task.materialize_budget = Duration::from_secs(45);
        task.readers
            .get_mut()
            .insert("viewer-session".into(), Reader::new(at));
        spawn_generation(&serve.shared, &rendition, at, None, None).await;
        tokio::time::timeout(Duration::from_secs(90), async {
            loop {
                if let Some(failure) = rendition.failure() {
                    panic!("writer failed: {failure:?}");
                }
                let manifest = rendition.manifest.lock().await;
                let delivered = manifest.state(at).expect("entry").is_materialized();
                drop(manifest);
                if delivered {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the selected writer produces the same planned entry");
        rendition
            .slot
            .retire_storage()
            .await
            .expect("reap VOD writer");

        let init = tokio::fs::read(rendition.dir.path().join("init.mp4"))
            .await
            .expect("served init");
        let segment = tokio::fs::read(rendition.dir.path().join(segment_name(u64::from(at))))
            .await
            .expect("served segment");
        let mut reader = FragmentReader::new();
        reader.push(&init);
        let Some(plurx_core::fmp4::Unit::Init(init)) = reader.next_unit().expect("init") else {
            panic!("served init");
        };
        reader.push(&segment);
        let Some(plurx_core::fmp4::Unit::Fragment(media)) = reader.next_unit().expect("media")
        else {
            panic!("served fragment");
        };
        let video = media
            .track(init.video().expect("video track").id)
            .expect("video fragment");
        assert_eq!(video.base_decode_time, entry.start_ticks);
    }
}
