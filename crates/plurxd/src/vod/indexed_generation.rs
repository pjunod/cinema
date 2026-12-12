use super::*;
use crate::copy_analysis::{CopyRecipe, LocalPlaybackOwner};
use crate::copy_normalization::CopyNormalizationContract;
use crate::copyrange::pipes::spawn_source_generation_at;
use crate::copyrange::{
    run_source_census, CopyClockCensus, CopyGenerationOwner, CopyMuxEvent, ObservedCopyMux,
    RunningCopyGeneration, SOURCE_SEEK_BOOTSTRAP_BYTES,
};
use crate::source_input::{SourceInput, SourceSeekBootstrap};
use plurx_core::store::background_jobs_resources::ForegroundSourcePolicy;
use std::sync::atomic::AtomicBool;
use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(super) enum Refusal {
    SourceIdentity,
    Owner,
    PlanEntry,
    UnsupportedRecipe,
    SplitFamily,
    Memory,
    Census(String),
    Init,
    Launch(String),
    /// The generation reading the duplex stopped; only its own failure says why.
    Downstream(String),
    /// The generation failed while this writer was feeding it.
    Generation(String),
    Verification(String),
    Reap(String),
}

impl Refusal {
    fn code(&self) -> &'static str {
        match self {
            Self::SourceIdentity => "source_identity",
            Self::Owner => "local_owner",
            Self::PlanEntry => "plan_entry",
            Self::UnsupportedRecipe => "recipe",
            Self::SplitFamily => "split_family",
            Self::Memory => "copy_memory",
            Self::Census(_) => "census",
            Self::Init => "init",
            Self::Launch(_) => "launch",
            Self::Downstream(_) => "downstream",
            Self::Generation(_) => "generation",
            Self::Verification(_) => "verification",
            Self::Reap(_) => "reap",
        }
    }

    pub(super) fn report(&self, rendition: &Rendition, at: u32) {
        let detail = match self {
            Self::Census(detail)
            | Self::Launch(detail)
            | Self::Downstream(detail)
            | Self::Generation(detail)
            | Self::Verification(detail)
            | Self::Reap(detail) => Some(detail.as_str()),
            _ => None,
        };
        tracing::info!(target: "plurxd::vodserve",
            rendition = %rendition.key, file_id = rendition.recipe.file.id, start_entry = at,
            refusal = self.code(), ?detail, "indexed local range refused");
    }
}

pub(super) fn report_split(file_id: i64) {
    tracing::info!(target: "plurxd::vodserve", file_id,
        refusal = Refusal::SplitFamily.code(), "indexed local range refused");
}

pub(super) async fn try_spawn(
    shared: &Arc<Shared>,
    rendition: &Arc<Rendition>,
    at: u32,
    epoch: u64,
) -> Result<bool, Refusal> {
    let recipe = &rendition.recipe;
    let (Some(index), Some(init_contract)) = (&rendition.index, &recipe.copy_index_init_contract)
    else {
        return Ok(false);
    };
    if recipe.encoding.is_some() || recipe.audio_excluded || rendition.private_storage.is_some() {
        return Ok(false);
    }
    let (session, viewer) = local_owner(rendition).await.ok_or(Refusal::Owner)?;
    // The observed converter uses identity curves. An indexed fitted recipe
    // must keep the writer that owns those exact pinned curves.
    if recipe.video.dolby_vision_refit().is_some() {
        return Err(Refusal::UnsupportedRecipe);
    }
    let source = rendition.source.as_ref().ok_or(Refusal::SourceIdentity)?;
    if recipe.source_object_version.as_deref() != Some(source.object_version())
        || !recipe_engine_is_current(recipe).await
    {
        return Err(Refusal::SourceIdentity);
    }
    let at = video_entry_at_or_before(&rendition.plan, at);
    let entry = rendition.plan.entry(at).ok_or(Refusal::PlanEntry)?;
    let row = plurx_core::segplan::entry_row(index, entry).ok_or(Refusal::PlanEntry)?;
    if index.timescale != rendition.timescale || index.rows.first().is_none_or(|row| row.dts != 0) {
        return Err(Refusal::PlanEntry);
    }
    let deadline = tokio::time::Instant::now() + rendition.materialize_budget;
    let copy_recipe = CopyRecipe {
        video: recipe.video,
        audio_index: recipe.audio_index,
        transcode_audio: recipe.aac,
        audio_delivery: recipe.audio_delivery.clone(),
    };
    let file = &recipe.file;
    let tracks = copy_recipe.tracks(file);
    let pool = shared.indexed_copy_memory.get().ok_or(Refusal::Memory)?;
    let charge = crate::copyrange::admission_charge(
        file.size,
        file.duration_ms,
        tracks.audio_bits_per_second,
    );
    let memory = Arc::new(
        pool.acquire(charge, crate::admission::CopyPriority::Live, deadline)
            .await
            .map_err(|_| Refusal::Memory)?,
    );
    if !current(rendition, epoch) {
        return Ok(true);
    }
    let identity = shared
        .source_identity
        .lock()
        .expect("source identity")
        .clone()
        .ok_or(Refusal::SourceIdentity)?;
    let custody = Arc::new(
        identity
            .request(
                Arc::clone(&shared.store),
                file,
                &session,
                uuid::Uuid::new_v4(),
                ForegroundSourcePolicy::Rolling,
            )
            .object_version(source.object_version())
            .register(format!("indexed-vod-{epoch}"))
            .await
            .map_err(Refusal::Launch)?,
    );
    let dispatch = rendition
        .source_owners
        .begin_generation()
        .map_err(|_| Refusal::Owner)?;
    let held = source.reopen(file).await.map_err(Refusal::Census)?;
    let census_input = SourceInput::open_foreground_lent(&custody, held, &file.path)
        .await
        .map_err(Refusal::Census)?;
    let census = run_source_census(
        census_input,
        source.object_version().to_owned(),
        file,
        recipe.video,
        CopyGenerationOwner::Local {
            owners: &rendition.source_owners,
            dispatch,
            viewer: &viewer,
            memory: &memory,
        },
        Arc::new(crate::prodrun::ProducerSlot::new()),
        &shared.runtime_cache,
        Some(deadline.into_std()),
        &CancellationToken::new(),
    )
    .await
    .map_err(Refusal::Census)?;
    let contract = CopyNormalizationContract::from_head(
        file,
        recipe.video,
        &census.raw_canonical_init,
        &census.raw_canonical_fragment,
    )
    .map_err(|_| Refusal::Init)?;
    if contract.init_contract_sha256() != init_contract {
        return Err(Refusal::Init);
    }
    let wanted_ms = if at == 0 {
        0
    } else {
        census
            .media_origin_ms(entry.start_ticks, 0, 0, index.timescale)
            .map_err(Refusal::Census)?
            .max(0)
    };
    let mut mux = ObservedCopyMux::new(
        Arc::new(contract),
        census.first_dts,
        0,
        tracks,
        recipe.video,
        false,
        Arc::clone(&memory),
    )
    .map_err(Refusal::Verification)?;
    mux.expect_index(Arc::new(index.clone()), row)
        .map_err(Refusal::Verification)?;
    let args = copy_recipe
        .args(file, wanted_ms as f64 / 1000.0)
        .map_err(|error| Refusal::Launch(error.into()))?;
    if !current(rendition, epoch)
        || local_owner(rendition).await.as_ref() != Some(&(session, viewer.clone()))
    {
        return Ok(true);
    }
    let dispatch = rendition
        .source_owners
        .begin_generation()
        .map_err(|_| Refusal::Owner)?;
    let custody = Arc::try_unwrap(custody).map_err(|_| Refusal::Owner)?;
    let held = source.reopen(file).await.map_err(Refusal::Launch)?;
    let mut input = SourceInput::open_foreground_with_custody(custody, held, &file.path)
        .await
        .map_err(Refusal::Launch)?;
    let seek = match input.seal_seek_bootstrap_limit(SOURCE_SEEK_BOOTSTRAP_BYTES) {
        Ok(seek) => seek,
        Err(error) => {
            let _ = input.close_and_wait().await;
            return Err(Refusal::Launch(error));
        }
    };
    if let Err(error) = input
        .publish_source_observer(&rendition.source_owners, epoch)
        .await
    {
        let _ = input.close_and_wait().await;
        return Err(Refusal::Launch(error));
    }
    if !current(rendition, epoch) {
        let _ = input.close_and_wait().await;
        return Ok(true);
    }
    let running = spawn_source_generation_at(
        input,
        &file.path,
        &args,
        &shared.runtime_cache,
        CopyGenerationOwner::Local {
            owners: &rendition.source_owners,
            dispatch,
            viewer: &viewer,
            memory: &memory,
        },
        Arc::clone(&rendition.slot),
        at,
    )
    .await
    .map_err(Refusal::Launch)?;
    shared
        .pool
        .metrics_handle()
        .count_producer_generation(VodProducerKind::Copy);
    tracing::info!(target: "plurxd::vodserve", rendition = %rendition.key,
        file_id = file.id, start_entry = at, "spawned indexed local range");
    let supervisor_shared = Arc::clone(shared);
    let supervisor_rendition = Arc::clone(rendition);
    let (shared, rendition) = (Arc::clone(shared), Arc::clone(rendition));
    let task = tokio::spawn(async move {
        supervise(
            shared,
            rendition,
            at,
            epoch,
            running,
            mux,
            Landing {
                census,
                seek,
                wanted_ms,
            },
        )
        .await;
    });
    tokio::spawn(async move {
        if task.await.is_err() {
            record_failure(
                &supervisor_shared,
                &supervisor_rendition,
                crate::playback_control::ProducerDecisionReason::ReaderFailed,
                "indexed local range writer panicked".to_owned(),
            );
        }
    });
    Ok(true)
}

async fn local_owner(rendition: &Rendition) -> Option<(String, LocalPlaybackOwner)> {
    let readers = rendition.readers.lock().await;
    let mut live = readers.iter().filter(|(_, reader)| {
        !reader.authority_only && !reader.draining_after_prepared_commit && !reader.on_demand_only
    });
    let (session, reader) = live.next()?;
    if live.next().is_some() {
        return None;
    }
    Some((session.clone(), reader.indexed_copy_owner.clone()?))
}

fn current(rendition: &Rendition, epoch: u64) -> bool {
    rendition.gen_epoch.load(Acquire) == epoch
        && !rendition.closed.load(Acquire)
        && rendition.failure().is_none()
}

struct Landing {
    census: CopyClockCensus,
    seek: SourceSeekBootstrap,
    wanted_ms: i64,
}

async fn supervise(
    shared: Arc<Shared>,
    rendition: Arc<Rendition>,
    at: u32,
    epoch: u64,
    mut running: RunningCopyGeneration,
    mut mux: ObservedCopyMux,
    landing: Landing,
) {
    let retirement = running.registration.retirement();
    let (mut write, read) = tokio::io::duplex(64 * 1024);
    let verified_eof = Arc::new(AtomicBool::new(false));
    use futures_util::FutureExt as _;
    // Keep ownership of the child and pipe tasks outside the unwind boundary
    // so a parser or sink panic still follows exact settlement.
    let result = std::panic::AssertUnwindSafe(async {
        tokio::join!(
            async {
                let observed = drive(
                    &rendition,
                    &mut running,
                    &mut mux,
                    &landing,
                    &mut write,
                    &retirement,
                )
                .await;
                verified_eof.store(observed.is_ok(), Release);
                drop(write);
                observed
            },
            run_generation(
                Arc::clone(&shared),
                Arc::clone(&rendition),
                Box::new(read),
                at,
                epoch,
                retirement.clone(),
                GenerationInput::Indexed(Arc::clone(&verified_eof))
            )
        )
    })
    .catch_unwind()
    .await;
    let (observed, (outcome, completed)) = result.unwrap_or_else(|_| {
        (
            Err(Refusal::Verification("indexed writer panicked".into())),
            (None, None),
        )
    });
    let cancelled = retirement.is_cancelled();
    let mut refusal = match (observed, outcome.as_ref()) {
        // A closed duplex is the generation having stopped; say why it did.
        (Err(Refusal::Downstream(_)), Some(Outcome::Failed(failure))) => {
            Some(Refusal::Generation(format!("{failure:?}")))
        }
        (Err(refusal), _) => Some(refusal),
        (
            Ok(()),
            Some(Outcome::Ran {
                produced_through: Some(last),
            }),
        ) if *last >= at => None,
        (Ok(()), outcome) => Some(Refusal::Verification(format!("{outcome:?}"))),
    };
    if let Err(error) = rendition.dir.join_writes().await {
        refusal.get_or_insert_with(|| Refusal::Generation(error.to_string()));
    }
    if refusal.is_some() && !cancelled && current(&rendition, epoch) {
        // The driver is the only launcher. Decide before the exact slot
        // becomes available, so there is never a concurrent fallback spawn.
        rendition.indexed_fallback.store(true, Release);
    }
    let settled = running.settle(refusal.is_none()).await;
    drop(mux);
    if let Err(error) = settled {
        if current(&rendition, epoch) {
            Refusal::Reap(error).report(&rendition, at);
            rendition.kick();
        }
        return;
    }
    // As in the ordinary writer, complete metadata for already settled
    // writes even if the driver has since retired the child.
    if let (None, Some((sink, _))) = (&refusal, completed) {
        vodgen::Sink::completed_output(&sink).await;
    }
    if !current(&rendition, epoch) || cancelled {
        return;
    }
    if let Some(refusal) = refusal {
        refusal.report(&rendition, at);
        rendition.kick();
        return;
    }
    if let Some(outcome) = outcome {
        on_generation_end(&shared, &rendition, outcome, epoch, at).await;
    }
}

async fn drive(
    rendition: &Rendition,
    running: &mut RunningCopyGeneration,
    mux: &mut ObservedCopyMux,
    landing: &Landing,
    writer: &mut DuplexStream,
    stop: &CancellationToken,
) -> Result<(), Refusal> {
    loop {
        let pipes = running
            .pipes
            .as_mut()
            .ok_or_else(|| Refusal::Launch("output pipe absent".into()))?;
        let event = tokio::select! { biased;
            () = stop.cancelled() => return Err(Refusal::Owner),
            event = pipes.next() => event.ok_or_else(|| Refusal::Launch("output pipe closed".into()))?,
        };
        let eof = pipes.all_eof();
        let events = mux
            .step_indexed(event, stop)
            .await
            .map_err(Refusal::Verification)?;
        let released_av = events
            .iter()
            .any(|event| matches!(event, CopyMuxEvent::IndexedAv(_)));
        emit(rendition, landing, writer, stop, events).await?;
        mux.after_apply(released_av).await;
        if eof {
            break;
        }
    }
    running
        .slot
        .request_registered_completion(&running.registration)
        .await
        .map_err(|error| Refusal::Reap(error.to_string()))?;
    let status = tokio::select! { biased;
        () = stop.cancelled() => return Err(Refusal::Owner),
        status = running.registration.wait_child_exit() => status,
    };
    if !status.success() {
        return Err(Refusal::Launch(format!("copy child exited with {status}")));
    }
    running
        .join_completed_outputs()
        .await
        .map_err(Refusal::Reap)?;
    let (tail, _) = mux.finish_indexed().map_err(Refusal::Verification)?;
    emit(rendition, landing, writer, stop, tail).await
}

async fn emit(
    rendition: &Rendition,
    landing: &Landing,
    writer: &mut DuplexStream,
    stop: &CancellationToken,
    events: Vec<CopyMuxEvent>,
) -> Result<(), Refusal> {
    for event in events {
        let bytes = match event {
            CopyMuxEvent::IndexedInit(init) => {
                if sealed_init_refusal(&rendition.recipe, rendition.index.as_ref(), &init).is_some()
                    || rendition
                        .identity
                        .lock()
                        .await
                        .identity
                        .as_ref()
                        .is_some_and(|identity| identity.served_init_for(&init).is_err())
                {
                    return Err(Refusal::Init);
                }
                init.bytes
            }
            CopyMuxEvent::Origin { first_packet, .. } => {
                landing
                    .census
                    .verify_seek_landing(first_packet, landing.wanted_ms)
                    .map_err(Refusal::Verification)?;
                landing.seek.verified_landing();
                continue;
            }
            CopyMuxEvent::IndexedAv(bytes) => bytes,
            _ => return Err(Refusal::Verification("unexpected copy output".into())),
        };
        tokio::select! { biased;
            () = stop.cancelled() => return Err(Refusal::Owner),
            result = writer.write_all(&bytes) => result.map_err(|error| Refusal::Downstream(error.to_string()))?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vodserve::tests::{media_file_at, synthetic_rendition};
    use plurx_core::{fmp4::FragmentReader, store::SqliteStore, testfixtures};

    #[tokio::test]
    async fn indexed_local_vod_seeks_and_falls_back_through_the_driver_after_row_refusal() {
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
        let built =
            crate::fragindex::build(&file, video, root.path(), Duration::from_secs(90)).await;
        let crate::fragindex::IndexOutcome::Built(index) = built else {
            panic!("fixture index: {built:?}");
        };
        let mut reader = FragmentReader::new();
        reader.push(&testfixtures::video_only_pipe("clean-cra"));
        let Some(plurx_core::fmp4::Unit::Init(init)) = reader.next_unit().expect("canonical init")
        else {
            panic!("canonical init");
        };
        let contract =
            crate::copy_normalization::served_init_contract_sha256(&init, &index.promotion)
                .expect("sealed init contract");
        let serve = VodServe::new(root.path().join("outputs"), Arc::new(store));
        serve.attach_indexed_copy_memory(crate::admission::CopyMemoryPool::new(1 << 30));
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
        for (at, corrupt) in [(0, false), (0, true), (1, false), (1, true)] {
            let entry = plan.entry(at).expect("a planned video entry");
            let row = plurx_core::segplan::entry_row(&index, entry).expect("indexed entry");
            let mut index = (*index).clone();
            if corrupt {
                // The ordinary writer can still verify the bytes and slices.
                index.rows[row].first_cto = Some(index.rows[row].first_cto.unwrap_or_default() + 1);
            }
            let source = crate::fragment_index_cluster::open_source_playback_fence(&file, None)
                .await
                .expect("source fence");
            let scratch = root.path().join(format!(
                "{}-{at}",
                if corrupt { "refused" } else { "verified" }
            ));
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
            task.index = Some(index);
            task.materialize_budget = Duration::from_secs(45);
            let mut local = Reader::new(at);
            local.indexed_copy_owner = Some(
                LocalPlaybackOwner::of(&crate::state::PlaybackViewerDemand {
                    principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                        user_id: 7,
                    },
                    playback_id: "indexed-fixture".into(),
                })
                .expect("local owner"),
            );
            task.readers
                .get_mut()
                .insert("viewer-session".into(), local);

            assert!(try_spawn(&serve.shared, &rendition, at, 0)
                .await
                .expect("real indexed spawn"));
            if corrupt {
                tokio::time::timeout(Duration::from_secs(90), async {
                    while !rendition.indexed_fallback.load(Acquire) {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("exact row mismatch requests fallback");
                // As in the driver, physically settle the old slot first.
                rendition
                    .slot
                    .retire_storage()
                    .await
                    .expect("physical settlement");
                assert!(!rendition
                    .manifest
                    .lock()
                    .await
                    .state(at)
                    .expect("entry")
                    .is_materialized());
                rendition.gen_epoch.fetch_add(1, AcqRel);
                spawn_generation(&serve.shared, &rendition, at, None, None).await;
            }
            tokio::time::timeout(Duration::from_secs(90), async {
                loop {
                    assert!(
                        !rendition.indexed_fallback.load(Acquire),
                        "unexpected range refusal"
                    );
                    if let Some(failure) = rendition.failure() {
                        panic!("writer failed: {failure:?}");
                    }
                    let manifest = rendition.manifest.lock().await;
                    let delivered = if corrupt {
                        manifest.state(at).expect("entry").is_materialized()
                    } else {
                        manifest.next_gap(at).is_none()
                    };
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
            if at == 0 && !corrupt {
                // The indexed head keeps the source's A/V offset: the audio
                // that led video was dropped whole, so the first kept frame
                // starts inside one AAC frame after film zero, not at it.
                let audio = init
                    .tracks
                    .iter()
                    .find(|track| track.kind == plurx_core::fmp4::TrackKind::Audio)
                    .expect("audio track");
                let audio = media.track(audio.id).expect("audio fragment");
                assert!(
                    (1..1024).contains(&audio.base_decode_time),
                    "head audio at {}",
                    audio.base_decode_time
                );
            }
        }
    }
}
