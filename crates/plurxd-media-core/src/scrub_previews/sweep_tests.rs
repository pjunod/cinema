use super::*;
use crate::admission::Priority;
use crate::scrub_previews::{eviction_order, locked, SetUse, GROWING_MS};
use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
use plurx_core::store::SqliteStore;

fn manifest(generation: &str, ready: u32, count: u32) -> Manifest {
    Manifest {
        generation: generation.into(),
        interval_ms: 10_000,
        tile_width: 320,
        tile_height: 180,
        columns: COLUMNS,
        rows: ROWS,
        tile_count: count,
        ready_tiles: ready,
    }
}

const GENERATION: &str = "00112233445566aa";

#[test]
fn tiles_are_ten_seconds_apart_closer_in_short_files_and_bounded_in_long_ones() {
    let planned = |ms| Manifest::planned(GENERATION.into(), ms);
    let film = planned(2 * 60 * 60 * 1000);
    assert_eq!((film.interval_ms, film.tile_count), (10_000, 720));
    let short = planned(4 * 60 * 1000);
    assert_eq!((short.interval_ms, short.tile_count), (2_000, 120));
    let marathon = planned(40 * 60 * 60 * 1000);
    assert!(marathon.tile_count <= 3_000, "{marathon:?}");
    assert!(i64::from(marathon.tile_count) * marathon.interval_ms >= 40 * 60 * 60 * 1000);
    // A partial last step still has a tile, taken inside the file.
    let odd = planned(1_205_000);
    assert_eq!(odd.tile_count, 121);
    assert_eq!(tile_mark_ms(&odd, 120, 1_205_000), 1_202_500);
    assert_eq!(tile_mark_ms(&odd, 0, 1_205_000), 5_000);
}

#[test]
fn a_manifest_from_a_peer_is_checked_before_it_is_served() {
    assert!(manifest(GENERATION, 25, 720).plausible());
    assert!(!manifest(GENERATION, 0, 720).plausible(), "nothing ready");
    assert!(!manifest(GENERATION, 721, 720).plausible());
    assert!(!manifest("../../../etc/pas", 25, 720).plausible());
    let mut zero = manifest(GENERATION, 25, 720);
    zero.interval_ms = 0;
    assert!(!zero.plausible(), "a client divides by it");
    let partial = manifest(GENERATION, 50, 720);
    assert!(partial.has_sheet(1));
    assert!(!partial.has_sheet(2));
    assert!(!partial.has_sheet(u32::MAX));
}

#[test]
fn one_node_finishes_a_set_that_two_started() {
    let held = |ready, idle_ms| HeldSet {
        manifest: manifest(GENERATION, ready, 100),
        idle_ms,
    };
    let peer = |node: &str, set| vec![(node.to_owned(), set)];
    let left =
        |peers: &[_], own, ready, wanted| left_to_a_peer(peers, GENERATION, own, ready, wanted);
    let done = peer("node-b", held(100, i64::MAX));
    assert!(left(&done, "node-a", 0, false));
    assert!(left(&done, "node-a", 25, false));
    let working = peer("node-b", held(25, 1_000));
    assert!(left(&working, "node-a", 0, false));
    assert!(!left(&working, "node-a", 25, false));
    assert!(left(&working, "node-c", 25, false));
    // The one that got further goes on, whatever its name.
    assert!(!left(&working, "node-c", 50, false));
    assert!(left(&peer("node-b", held(50, 1_000)), "node-a", 25, false));
    let abandoned = peer("node-b", held(25, ABANDONED_MS));
    assert!(!left(&abandoned, "node-c", 0, false));
    // A viewer waits: what its maker left alone for a while does not count.
    let paused = peer("node-b", held(25, GROWING_MS));
    assert!(left(&paused, "node-c", 0, false));
    assert!(!left(&paused, "node-c", 0, true));
    assert!(left(&working, "node-c", 0, true));
    let other = peer(
        "node-b",
        HeldSet {
            manifest: manifest("ffffffffffffffff", 100, 100),
            idle_ms: 0,
        },
    );
    assert!(!left(&other, "node-c", 0, false));
}

fn used(name: &str, bytes: u64, at: u64) -> SetUse {
    SetUse {
        path: PathBuf::from("/cache/scrub-previews").join(name),
        file_id: 1,
        bytes,
        last_used: SystemTime::UNIX_EPOCH + Duration::from_secs(at),
        complete: true,
        is_set: true,
    }
}

#[test]
fn a_full_allotment_gives_way_only_to_a_better_claim() {
    let at = |secs| SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
    let held = || vec![used("1-new", 40, 300), used("2-old", 40, 100)];
    let new = Path::new("/cache/scrub-previews/3-x");
    assert_eq!(victims(held(), new, 20, 100, at(0)), Some(vec![]), "fits");
    assert_eq!(
        victims(held(), new, 40, 100, at(200)),
        Some(vec![PathBuf::from("/cache/scrub-previews/2-old")])
    );
    assert_eq!(
        victims(held(), new, 40, 100, at(50)),
        None,
        "an older file does not push out a set used since"
    );
    assert_eq!(victims(held(), new, 200, 100, at(500)), None, "never fits");
    let own = Path::new("/cache/scrub-previews/2-old");
    assert_eq!(
        victims(held(), own, 60, 100, at(0)),
        Some(vec![]),
        "a resumed set is not counted twice"
    );
}

#[test]
fn sets_inside_the_allotment_are_the_last_thing_evicted() {
    let now = SystemTime::now();
    let order = eviction_order(
        vec![used("1-old", 60, 100), used("2-new", 60, 200)],
        100,
        now,
    );
    let last_used = |name: &str| {
        order
            .iter()
            .find(|entry| entry.path.ends_with(name))
            .expect("listed")
            .last_used
    };
    assert_eq!(last_used("2-new"), now);
    assert_eq!(
        last_used("1-old"),
        SystemTime::UNIX_EPOCH + Duration::from_secs(100)
    );
}

#[test]
fn a_ppm_is_read_only_when_its_size_is_the_one_it_states() {
    let mut frame = b"P6\n2 1\n255\n".to_vec();
    frame.extend_from_slice(&[1, 2, 3, 10, 32, 9]);
    assert_eq!(parse_ppm(&frame), Some((2, 1, vec![1, 2, 3, 10, 32, 9])));
    assert_eq!(parse_ppm(&frame[..frame.len() - 1]), None);
    assert_eq!(parse_ppm(b""), None);
    assert_eq!(parse_ppm(b"P6\n9000 9000\n255\n"), None);
}

/// Peers that hold whatever a test says they do.
#[derive(Default)]
struct Host(std::sync::Mutex<Vec<(String, HeldSet)>>);
#[async_trait::async_trait]
impl SweepHost for Host {
    async fn enabled(&self) -> bool {
        true
    }
    async fn elsewhere(&self, _file_id: i64, _generation: &str) -> Vec<(String, HeldSet)> {
        self.0.lock().expect("peers").clone()
    }
}

struct Fixture {
    _base: tempfile::TempDir,
    sweep: Sweep,
    host: Arc<Host>,
    file: MediaFile,
    source: PathBuf,
}

/// A library of one file `length` seconds long whose picture brightens with
/// time, so a tile says where it came from. `None` without ffmpeg.
async fn fixture(length: u32, codec: &[&str]) -> Option<Fixture> {
    fixture_at(2, length, codec).await
}

async fn fixture_at(rate: u32, length: u32, codec: &[&str]) -> Option<Fixture> {
    let base = crate::test_tempdir().expect("base");
    let root = std::fs::canonicalize(base.path()).expect("canonical");
    let source = root.join("film.mkv");
    let made = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-nostdin", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(format!(
            "color=c=black:s=40x17:r={rate}:d={length},geq=lum='16+219*T/{length}':cb=128:cr=128,scale=640:272:flags=neighbor"
        ))
        .args(codec)
        .arg(&source)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("skipping: ffmpeg not installed");
        return None;
    }
    // Old enough not to be a recording.
    std::fs::File::options()
        .write(true)
        .open(&source)
        .and_then(|file| file.set_modified(SystemTime::now() - Duration::from_secs(3600)))
        .expect("age the source");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "films".into(),
            kind: LibraryKind::Movies,
            paths: vec![root.clone()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "film".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let metadata = std::fs::metadata(&source).expect("metadata");
    let mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("after the epoch")
        .as_secs();
    let id = store
        .upsert_file(
            item,
            source.to_str().expect("path"),
            i64::try_from(metadata.len()).expect("size"),
            i64::try_from(mtime).expect("mtime"),
            &ProbeResult {
                duration_ms: Some(i64::from(length) * 1000),
                video_codec: Some("h264".into()),
                width: Some(640),
                height: Some(272),
                raw_json: Some("{}".into()),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let file = store.get_file(id).await.expect("read").expect("row");
    let transcode = Arc::new(crate::transcode::TranscodeManager::new(
        Arc::clone(&store),
        root.join("runtime"),
        Default::default(),
        plurx_core::transcode::Pipeline::Cpu,
    ));
    let previews = ScrubPreviews::new(&root.join("runtime"));
    let host = Arc::new(Host::default());
    Some(Fixture {
        _base: base,
        sweep: Sweep::new(SweepDeps {
            store,
            node_id: "node-a".into(),
            transcode,
            runtime_cache: root.join("runtime"),
            previews,
            host: host.clone(),
        }),
        host,
        file,
        source,
    })
}

const CLOSED_GOPS: &[&str] = &["-c:v", "libx264", "-preset", "ultrafast", "-g", "4"];

/// The brightness of the first `count` tiles, 0 to 255, in tile order.
async fn tile_levels(fixture: &Fixture, count: u32) -> Vec<u8> {
    let previews = &fixture.sweep.deps.previews;
    let generation = generation(&fixture.file);
    let mut levels = Vec::new();
    for index in 0..count.div_ceil(TILES_PER_SHEET) {
        let (jpeg, _pin) = previews
            .sheet(&fixture.file, &generation, index)
            .await
            .expect("read")
            .expect("sheet");
        let path = fixture.source.with_extension(format!("{index}.jpg"));
        std::fs::write(&path, jpeg).expect("copy");
        let output = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .args(["-nostdin", "-loglevel", "error", "-i"])
            .arg(&path)
            .args(["-vf", "format=gray", "-f", "rawvideo", "-"])
            .output()
            .expect("decode the sheet");
        // The mean of every pixel of a cell. A scaler would do it in one step,
        // but some builds blend in lines of the cell below.
        let (width, height) = (320, 136);
        let stride = width * COLUMNS as usize;
        assert_eq!(output.stdout.len(), stride * height * ROWS as usize);
        for cell in 0..TILES_PER_SHEET as usize {
            let (row, column) = (cell / COLUMNS as usize, cell % COLUMNS as usize);
            let sum: usize = (row * height..(row + 1) * height)
                .flat_map(|line| &output.stdout[line * stride + column * width..][..width])
                .map(|level| usize::from(*level))
                .sum();
            levels.push(u8::try_from(sum / (width * height)).expect("a level"));
        }
    }
    levels.truncate(count as usize);
    levels
}

/// Ten seconds and 140 frames between keyframes: more than an HEVC picture
/// order count can span when nothing in between is decoded.
#[tokio::test]
async fn a_tile_between_distant_hevc_keyframes_shows_the_earlier_one() {
    let codec = [
        "-c:v",
        "libx265",
        "-preset",
        "ultrafast",
        "-x265-params",
        "keyint=140:min-keyint=140:scenecut=0:open-gop=1:log-level=none:pools=1:frame-threads=1",
    ];
    let Some(mut fixture) = fixture_at(14, 70, &codec).await else {
        return;
    };
    assert!(turns_until(&mut fixture, 1).await);
    let held = fixture.sweep.deps.previews.held(&fixture.file).await;
    assert!(held.is_some_and(|held| held.manifest.complete()));
    let levels = tile_levels(&fixture, 35).await;
    for (tile, level) in levels.iter().enumerate() {
        // Its middle is 2n+1 seconds in, and the keyframe a multiple of ten.
        let expected = 255.0 * ((2 * tile + 1) / 10 * 10) as f64 / 70.0;
        assert!(
            (f64::from(*level) - expected).abs() < 5.0,
            "tile {tile} is {level}, expected about {expected}: {levels:?}"
        );
    }
}

#[tokio::test]
async fn an_idle_node_makes_a_set_whose_tiles_show_their_own_time() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let shutdown = CancellationToken::new();
    assert!(turns_until(&mut fixture, 1).await);
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    assert_eq!(
        previews.snapshot().sets_built,
        1,
        "{:?}",
        previews.snapshot()
    );
    let held = previews.held(&fixture.file).await.expect("a set").manifest;
    assert!(held.complete(), "{held:?}");
    assert_eq!((held.tile_width, held.tile_height), (320, 136));
    assert_eq!((held.interval_ms, held.tile_count), (2_000, 35));
    let generation = held.generation.clone();
    let levels = tile_levels(&fixture, 35).await;
    for (tile, level) in levels.iter().enumerate() {
        // Tile n is the keyframe at or before its middle, 2n+1 seconds in.
        let expected = 255.0 * (2 * tile) as f64 / 70.0;
        assert!(
            (f64::from(*level) - expected).abs() < 5.0,
            "tile {tile} is {level}, expected about {expected}: {levels:?}"
        );
    }
    assert!(
        previews
            .sheet(&fixture.file, &generation, 2)
            .await
            .expect("read")
            .is_none(),
        "there is no third sheet"
    );
    // A replaced file has no set, and its old sheets are not served for it.
    let mut replaced = fixture.file.clone();
    replaced.size += 1;
    assert!(previews.held(&replaced).await.is_none());
    assert!(previews
        .sheet(&replaced, &generation, 0)
        .await
        .expect("read")
        .is_none());
    // Nothing is left to do, and the source lease is gone.
    let (_, wakeable) = fixture.sweep.turn(&shutdown).await;
    assert!(wakeable, "the sweep rests until a file is wanted or added");
    assert_eq!(previews.snapshot().sets_built, 1);
}

#[tokio::test]
async fn a_node_in_use_starts_nothing() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let admissions = fixture.sweep.deps.transcode.admissions();
    let viewer = admissions.wait_for_slot();
    fixture.sweep.turn(&CancellationToken::new()).await;
    assert!(fixture
        .sweep
        .deps
        .previews
        .held(&fixture.file)
        .await
        .is_none());
    assert!(fixture.sweep.build.is_none());
    drop(viewer);
}

#[tokio::test]
async fn a_run_told_to_stop_keeps_its_place_and_blames_nobody() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let stopped = CancellationToken::new();
    stopped.cancel();
    fixture.sweep.turn(&stopped).await;
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    assert!(fixture.sweep.build.is_some(), "kept for the next run");
    assert_eq!(previews.snapshot().sets_failed, 0);
    assert!(turns_until(&mut fixture, 1).await);
    assert_eq!(previews.snapshot().sets_built, 1);
}

#[tokio::test]
async fn an_undecodable_file_is_noted_once_and_not_tried_again() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    // The same size and time, so only decoding can tell.
    let modified = std::fs::metadata(&fixture.source)
        .and_then(|metadata| metadata.modified())
        .expect("mtime");
    let size = usize::try_from(fixture.file.size).expect("size");
    std::fs::write(&fixture.source, vec![0x5a; size]).expect("damage");
    std::fs::File::options()
        .write(true)
        .open(&fixture.source)
        .and_then(|file| file.set_modified(modified))
        .expect("restore the time");
    let shutdown = CancellationToken::new();
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    for _ in 0..TURNS {
        fixture.sweep.turn(&shutdown).await;
        if previews.snapshot().sets_failed > 0 {
            break;
        }
    }
    assert_eq!(previews.snapshot().sets_failed, 1);
    assert!(previews.held(&fixture.file).await.is_none());
    previews.want(fixture.file.id);
    fixture.sweep.turn(&shutdown).await;
    assert_eq!(previews.snapshot().sets_failed, 1, "remembered");
}

#[tokio::test]
async fn a_file_a_viewer_opened_is_made_even_after_the_walk_passed_it() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    fixture.sweep.end_walk();
    fixture.sweep.covered = fixture.file.id;
    let shutdown = CancellationToken::new();
    fixture.sweep.turn(&shutdown).await;
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    assert_eq!(previews.snapshot().sets_built, 0);
    previews.want(fixture.file.id);
    assert!(turns_until(&mut fixture, 1).await);
    assert_eq!(previews.snapshot().sets_built, 1);
}

/// Whether the build at hand has a sheet.
fn has_a_sheet(sweep: &Sweep) -> bool {
    let build = sweep.build.as_ref();
    build.is_some_and(|build| build.stored.manifest.ready_tiles > 0)
}

/// Turns until the first sheet is written, then holds the build there. A run
/// ends after `RUN` whatever it made, and a loaded host may need several for
/// one sheet.
async fn stopped_after_a_sheet(fixture: &mut Fixture) -> PathBuf {
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    for _ in 0..TURNS {
        let stop = CancellationToken::new();
        let sheet_written = async {
            while previews
                .snapshot()
                .building
                .is_none_or(|(_, ready, _)| ready == 0)
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            stop.cancel();
            std::future::pending::<()>().await;
        };
        tokio::select! {
            _ = fixture.sweep.turn(&stop) => {}
            () = sheet_written => {}
        }
        if has_a_sheet(&fixture.sweep) {
            break;
        }
    }
    assert!(has_a_sheet(&fixture.sweep), "kept for the next run");
    let build = fixture.sweep.build.as_ref().expect("a build");
    build.dir.clone()
}

#[tokio::test]
async fn a_viewer_who_arrives_during_a_run_gets_the_lane_at_once() {
    let Some(mut fixture) = fixture(3000, CLOSED_GOPS).await else {
        return;
    };
    let transcode = Arc::clone(&fixture.sweep.deps.transcode);
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    let shutdown = CancellationToken::new();
    // A run that ends by itself just as the viewer arrives gives nothing up,
    // so that viewer comes again during the next one.
    let mut yielded = None;
    for _ in 0..TURNS {
        let over = CancellationToken::new();
        let viewer = async {
            while !transcode.admissions().background_is_active()
                || previews
                    .snapshot()
                    .building
                    .is_none_or(|(_, ready, _)| ready == 0)
            {
                if over.is_cancelled() {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let _waiting = transcode.admissions().wait_for_slot();
            let since = Instant::now();
            while transcode.admissions().background_is_active() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let waited = since.elapsed();
            // Still in line while the run ends.
            over.cancelled().await;
            Some(waited)
        };
        let run = async {
            let (pause, _) = fixture.sweep.turn(&shutdown).await;
            over.cancel();
            pause
        };
        let (pause, waited) = tokio::join!(run, viewer);
        if pause == BUSY {
            yielded = waited;
            break;
        }
    }
    // The local check, the kill, and at worst the grace for a hung child.
    let waited = yielded.expect("a run left for the viewer");
    assert!(waited < Duration::from_secs(3), "{waited:?}");
    let build = fixture.sweep.build.as_ref().expect("kept for later");
    assert!(!build.stored.manifest.complete());
    assert_eq!(build.failed, 0, "a killed frame is not the file's fault");
}

#[tokio::test]
async fn the_lane_is_given_back_even_when_a_child_will_not_die() {
    let Some(fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let transcode = &fixture.sweep.deps.transcode;
    let admission = transcode.admit_scrub_previews().await.expect("idle");
    let shutdown = CancellationToken::new();
    // The store never answers: the viewer is noticed all the same.
    let yielded =
        fixture
            .sweep
            .wait_to_yield(&admission, false, std::future::pending::<()>(), &shutdown);
    let _viewer = transcode.admissions().wait_for_slot();
    tokio::time::timeout(Duration::from_secs(2), yielded)
        .await
        .expect("noticed without the store");
}

#[tokio::test]
async fn sheets_removed_between_runs_are_never_counted_again() {
    let Some(mut fixture) = fixture(600, CLOSED_GOPS).await else {
        return;
    };
    let dir = stopped_after_a_sheet(&mut fixture).await;
    remove(&dir).await.expect("evict");
    let shutdown = CancellationToken::new();
    fixture.sweep.turn(&shutdown).await;
    assert!(fixture.sweep.build.is_none(), "put aside");
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    assert!(previews.held(&fixture.file).await.is_none());
    // Made again from the start when it comes up next. A run ends after a
    // while, so a slow machine needs more than one.
    previews.want(fixture.file.id);
    assert!(turns_until(&mut fixture, 1).await);
    let held = previews.held(&fixture.file).await.expect("set").manifest;
    assert!(held.complete());
    let sheets = held.tile_count.div_ceil(TILES_PER_SHEET);
    for index in 0..sheets {
        let sheet = previews.sheet(&fixture.file, &held.generation, index).await;
        assert!(sheet.expect("read").is_some(), "sheet {index} of {sheets}");
    }
}

#[tokio::test]
async fn a_build_is_left_to_the_peer_that_goes_first_when_both_started() {
    let Some(mut fixture) = fixture(600, CLOSED_GOPS).await else {
        return;
    };
    let dir = stopped_after_a_sheet(&mut fixture).await;
    let generation = generation(&fixture.file);
    let theirs = |node: &str| {
        let manifest = manifest(&generation, 25, 60);
        vec![(
            node.to_owned(),
            HeldSet {
                idle_ms: 0,
                manifest,
            },
        )]
    };
    let stopped = CancellationToken::new();
    stopped.cancel();
    *fixture.host.0.lock().expect("peers") = theirs("node-b");
    fixture.sweep.turn(&stopped).await;
    assert!(fixture.sweep.build.is_some(), "node-a goes before node-b");
    *fixture.host.0.lock().expect("peers") = theirs("node-0");
    fixture.sweep.turn(&stopped).await;
    assert!(fixture.sweep.build.is_none());
    assert!(!dir.exists(), "one copy in the cluster");
}

#[tokio::test]
async fn a_child_that_cannot_start_is_not_a_fault_of_the_file() {
    let mut missing = tokio::process::Command::new("/nonexistent/ffmpeg");
    let stop = CancellationToken::new();
    let child = run_child(&mut missing, "test", 64, &stop).await;
    assert!(matches!(child, Child::Unstarted));
}

#[tokio::test]
async fn bytes_later_known_to_be_dolby_vision_get_a_new_set() {
    let Some(fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let mut promoted = fixture.file.clone();
    promoted.hdr = Some("dolby_vision".into());
    assert_ne!(generation(&fixture.file), generation(&promoted));
    let mut layered = promoted.clone();
    layered.dolby_vision.bl_compat_id = Some(1);
    assert_ne!(generation(&promoted), generation(&layered));
}

/// Another library with a copy of the film, so its file is the newer one.
async fn second_library(fixture: &Fixture) -> (tempfile::TempDir, MediaFile) {
    let base = crate::test_tempdir().expect("base");
    let root = std::fs::canonicalize(base.path()).expect("canonical");
    let source = root.join("other.mkv");
    std::fs::copy(&fixture.source, &source).expect("copy");
    std::fs::File::options()
        .write(true)
        .open(&source)
        .and_then(|file| {
            file.set_modified(
                SystemTime::UNIX_EPOCH
                    + Duration::from_secs(u64::try_from(fixture.file.mtime).expect("mtime")),
            )
        })
        .expect("age the copy");
    let store = &fixture.sweep.deps.store;
    let library = store
        .create_library(&NewLibrary {
            name: "other films".into(),
            kind: LibraryKind::Movies,
            paths: vec![root],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "other".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let id = store
        .upsert_file(
            item,
            source.to_str().expect("path"),
            fixture.file.size,
            fixture.file.mtime,
            &ProbeResult {
                duration_ms: fixture.file.duration_ms,
                video_codec: Some("h264".into()),
                width: Some(640),
                height: Some(272),
                raw_json: Some("{}".into()),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let file = store.get_file(id).await.expect("read").expect("row");
    (base, file)
}

/// Another node prepares this file for a viewer, which closes its root.
async fn close_root(fixture: &Fixture, file: &MediaFile) -> BackgroundSourceOwner {
    let store = Arc::clone(&fixture.sweep.deps.store);
    let coordinator = StoreCoordinator::new(Arc::clone(&store), "node-b").expect("node");
    let LeaseClaim::Acquired(lease) = coordinator
        .acquire("subtitle-read-attest:node-b:0", LEASE)
        .await
        .expect("lease")
    else {
        panic!("the lease is free");
    };
    let owner = BackgroundSourceOwner::ReadAttestation {
        lease,
        file_id: file.id,
        source_size: file.size,
        source_mtime: file.mtime,
    };
    assert!(matches!(
        store
            .register_background_source_custody(owner.clone(), crate::clock::clock_ms())
            .await
            .expect("register"),
        BackgroundSourceRegistration::Registered(_)
    ));
    owner
}

/// Runs a set may take on a loaded host, where each stops after `RUN`. At
/// full length they still end before the harness kills the test.
const TURNS: usize = 30;

/// Turns, without the pauses between them, until `done` sets are made.
async fn turns_until(fixture: &mut Fixture, done: u64) -> bool {
    for _ in 0..TURNS {
        fixture.sweep.turn(&CancellationToken::new()).await;
        if fixture.sweep.deps.previews.snapshot().sets_built >= done {
            return true;
        }
    }
    false
}

#[tokio::test]
async fn a_root_without_room_does_not_hold_up_files_on_another() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let (_other, newer) = second_library(&fixture).await;
    let reader = close_root(&fixture, &newer).await;
    let previews = Arc::clone(&fixture.sweep.deps.previews);

    assert!(turns_until(&mut fixture, 1).await, "the open root goes on");
    assert!(previews.held(&fixture.file).await.is_some());
    assert!(previews.held(&newer).await.is_none());
    assert_eq!(fixture.sweep.aside.len(), 1, "kept for when there is room");

    // The reader leaves, and the wait is over.
    let store = Arc::clone(&fixture.sweep.deps.store);
    crate::background_jobs::settle_read_lease(&store, &reader, None, true).await;
    fixture.sweep.taken.clear();
    for aside in &mut fixture.sweep.aside {
        aside.due = Instant::now();
    }
    assert!(turns_until(&mut fixture, 2).await);
    assert!(previews.held(&newer).await.is_some());
}

#[tokio::test]
async fn files_passed_over_are_looked_at_again_once_their_root_has_room() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let root = fixture.sweep.root_of(&fixture.file.clone()).await;
    fixture
        .sweep
        .taken
        .insert(root, Instant::now() + Duration::from_secs(60));
    assert!(!turns_until(&mut fixture, 1).await);
    assert!(fixture.sweep.passed_over);
    assert!(
        fixture
            .sweep
            .rewalk_at
            .is_some_and(|at| at > Instant::now()),
        "a root that stays full does not cost a walk on every turn"
    );
    fixture.sweep.taken.clear();
    fixture.sweep.rewalk_at = Some(Instant::now());
    assert!(turns_until(&mut fixture, 1).await);
}

#[tokio::test]
async fn a_file_a_viewer_opens_is_not_held_back_by_its_root_and_keeps_its_place() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    stopped_after_a_sheet(&mut fixture).await;
    let build = fixture.sweep.build.take().expect("begun");
    let ready = build.stored.manifest.ready_tiles;
    fixture
        .sweep
        .put_aside(build, Duration::from_secs(60))
        .await;
    let root = fixture.sweep.root_of(&fixture.file.clone()).await;
    fixture
        .sweep
        .taken
        .insert(root, Instant::now() + Duration::from_secs(60));
    fixture.sweep.deps.previews.want(fixture.file.id);
    let Pick::Build(build) = fixture.sweep.pick(false).await.expect("catalogue") else {
        panic!("the wanted file is next");
    };
    assert!(build.wanted);
    assert_eq!(build.stored.manifest.ready_tiles, ready);
    assert!(fixture.sweep.aside.is_empty());
    fixture.sweep.build = Some(build);
    assert!(turns_until(&mut fixture, 1).await);
}

#[tokio::test]
async fn sets_a_viewer_wants_on_a_closed_root_leave_turns_for_other_roots() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let (_other, newer) = second_library(&fixture).await;
    stopped_after_a_sheet(&mut fixture).await;
    let mut build = fixture.sweep.build.take().expect("begun");
    // The walk may have begun with either file; the refusal is per root.
    let own = fixture.sweep.root_of(&build.file.clone()).await;
    build.wanted = true;
    let begun = build.file.id;
    fixture.sweep.put_aside(build, Duration::ZERO).await;
    fixture
        .sweep
        .closed
        .insert(own, Instant::now() + Duration::from_secs(60 * 60));
    assert!(
        fixture.sweep.due_aside(false).is_none(),
        "its root is closed"
    );
    assert!(turns_until(&mut fixture, 1).await, "the other root goes on");
    let other = if begun == newer.id {
        &fixture.file
    } else {
        &newer
    };
    assert!(fixture.sweep.deps.previews.held(other).await.is_some());
    // Open again, it goes before anything nobody asked for.
    fixture.sweep.closed.clear();
    assert_eq!(
        fixture.sweep.due_aside(false).map(|build| build.file.id),
        Some(begun)
    );
}

#[tokio::test]
async fn a_set_whose_sheets_were_removed_while_it_waited_is_begun_again() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    stopped_after_a_sheet(&mut fixture).await;
    let build = fixture.sweep.build.take().expect("begun");
    let dir = build.dir.clone();
    fixture.sweep.put_aside(build, Duration::ZERO).await;
    remove(&dir).await.expect("evicted");
    for _ in 0..3 {
        fixture.sweep.turn(&CancellationToken::new()).await;
        for (_, due) in &mut fixture.sweep.later {
            *due = Instant::now();
        }
    }
    assert!(turns_until(&mut fixture, 1).await);
}

#[tokio::test]
async fn an_opened_film_gets_its_pictures_while_it_plays_and_the_library_waits() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let transcode = Arc::clone(&fixture.sweep.deps.transcode);
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    let playing = transcode
        .admissions()
        .try_acquire(1, Priority::Live)
        .expect("a film plays here");
    assert!(!transcode.pretranscode_worker_idle());
    let shutdown = CancellationToken::new();
    let (_, wakeable) = fixture.sweep.turn(&shutdown).await;
    assert!(wakeable, "opening a film cuts the wait short");
    assert_eq!(previews.snapshot().sets_built, 0, "nobody opened it");
    previews.want(fixture.file.id);
    assert!(turns_until(&mut fixture, 1).await);
    assert_eq!(previews.snapshot().sets_built, 1);
    // And then nothing more while the film plays.
    let (_, newer) = second_library(&fixture).await;
    assert!(!turns_until(&mut fixture, 2).await);
    assert!(previews.held(&newer).await.is_none());
    drop(playing);
}

#[tokio::test]
async fn an_opened_film_never_takes_a_thread_a_stream_holds() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let transcode = Arc::clone(&fixture.sweep.deps.transcode);
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    let budget = transcode.software_budget().await;
    let playing = transcode
        .admissions()
        .try_admit_software(budget, budget, Priority::Live)
        .expect("a transcode uses every thread");
    previews.want(fixture.file.id);
    let (pause, _) = fixture.sweep.turn(&CancellationToken::new()).await;
    assert_eq!(pause, WANTED_BUSY);
    assert_eq!(previews.snapshot().waiting, Some(Waiting::Node));
    assert!(previews.held(&fixture.file).await.is_none());
    assert!(fixture.sweep.build.is_some(), "kept for later");
    drop(playing);
    assert!(turns_until(&mut fixture, 1).await);
    assert_eq!(previews.snapshot().sets_built, 1);
}

#[tokio::test]
async fn an_opened_film_leaves_for_a_start_that_lacks_capacity_only() {
    let Some(fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let transcode = &fixture.sweep.deps.transcode;
    let turn = transcode.wanted_scrub_previews_turn(LANE_WAIT).await;
    assert!(turn.is_some(), "a free lane");
    let admission = transcode
        .admit_wanted_scrub_previews(turn)
        .await
        .expect("a free thread");
    let mut start = transcode.admissions().queue_for_slot();
    assert!(!transcode.fragment_must_yield(&admission), "it may fit");
    let slot = transcode.admissions().try_acquire(1, Priority::Live);
    assert!(slot.is_some(), "and does, beside the pictures");
    start.mark_capacity_blocked();
    assert!(transcode.fragment_must_yield(&admission));
    let shutdown = CancellationToken::new();
    let never = std::future::pending::<()>();
    tokio::time::timeout(
        Duration::from_secs(2),
        fixture
            .sweep
            .wait_to_yield(&admission, true, never, &shutdown),
    )
    .await
    .expect("noticed at once");
    drop(admission);
    assert!(
        transcode
            .wanted_scrub_previews_turn(LANE_WAIT)
            .await
            .is_none(),
        "and stays away while it waits"
    );
}

#[tokio::test]
async fn an_opened_film_stands_in_line_for_the_lane_and_stops_no_job() {
    let Some(fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let transcode = Arc::clone(&fixture.sweep.deps.transcode);
    let lane = transcode.background_heavy_gate();
    let job = Arc::clone(&lane).acquire_owned().await.expect("a job");
    assert!(transcode
        .wanted_scrub_previews_turn(Duration::from_millis(20))
        .await
        .is_none());
    let pictures = transcode.wanted_scrub_previews_turn(LANE_WAIT);
    tokio::pin!(pictures);
    tokio::select! {
        biased;
        _ = &mut pictures => panic!("the job has the lane"),
        () = tokio::time::sleep(Duration::from_millis(20)) => {}
    }
    drop(job);
    assert!(
        Arc::clone(&lane).try_acquire_owned().is_err(),
        "a job that only tries does not get ahead"
    );
    assert!(pictures.await.is_some());
}

#[tokio::test]
async fn an_opened_film_gets_its_pictures_beside_a_job_that_keeps_the_lane() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let transcode = Arc::clone(&fixture.sweep.deps.transcode);
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    // An encode for the cache has the lane and an encoder for hours.
    let lane = transcode.background_heavy_gate();
    let job = Arc::clone(&lane).acquire_owned().await.expect("lane");
    let encoder = transcode
        .admissions()
        .try_acquire(1, Priority::Background)
        .expect("encoder");
    previews.want(fixture.file.id);
    assert!(turns_until(&mut fixture, 1).await);
    assert_eq!(previews.snapshot().sets_built, 1);
    drop((job, encoder));
    // Nobody opened this one, so it still waits for the lane.
    assert!(transcode.admit_scrub_previews().await.is_some());
    let _job = Arc::clone(&lane).acquire_owned().await.expect("lane");
    assert!(transcode.admit_scrub_previews().await.is_none());
}

#[tokio::test]
async fn pictures_without_the_lane_leave_the_other_jobs_their_turn() {
    let Some(fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let transcode = Arc::clone(&fixture.sweep.deps.transcode);
    let budget = transcode.software_budget().await;
    let lane = transcode.background_heavy_gate();
    let job = Arc::clone(&lane).acquire_owned().await.expect("lane");
    // Another companion may be a qualification that must not be disturbed.
    let helper = transcode
        .admissions()
        .try_admit_software(budget, 1, Priority::Companion)
        .expect("a thread");
    assert!(transcode.admit_wanted_scrub_previews(None).await.is_none());
    drop(helper);
    let pictures = transcode
        .admit_wanted_scrub_previews(None)
        .await
        .expect("beside the job");
    assert!(!transcode.fragment_must_yield(&pictures));
    assert!(!transcode.wanted_scrub_previews_must_wait());
    // The job is over. A scan needs every thread; the pictures leave for it
    // although it never had to wait for the lane.
    drop(job);
    let shutdown = CancellationToken::new();
    let leave = async {
        fixture
            .sweep
            .wait_to_yield(&pictures, true, std::future::pending(), &shutdown)
            .await;
        drop(pictures);
    };
    let (scan, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(transcode.admit_interactive_library(), leave)
    })
    .await
    .expect("asked to leave");
    let scan = scan.expect("the scan runs");
    assert!(!transcode.fragment_must_yield(&scan));
    assert!(transcode.admit_wanted_scrub_previews(None).await.is_none());
    drop(scan);
    assert!(!transcode.wanted_scrub_previews_must_wait());
    assert!(transcode.admit_wanted_scrub_previews(None).await.is_some());
}

/// A poster and an opened film's pictures each have a place, with or without
/// the lane; neither starts beside a companion that is not a picture, and both
/// leave when somebody asks them to.
#[tokio::test]
async fn a_wanted_poster_and_an_opened_film_make_their_pictures_together() {
    let Some(fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let transcode = Arc::clone(&fixture.sweep.deps.transcode);
    let lane = transcode.background_heavy_gate();
    for film_has_the_lane in [false, true] {
        let heavy = Arc::clone(&lane).acquire_owned().await.expect("lane");
        let (job, turn) = if film_has_the_lane {
            (None, Some(heavy))
        } else {
            (Some(heavy), None)
        };
        let film = transcode
            .admit_wanted_scrub_previews(turn)
            .await
            .expect("the film's pictures");
        let poster = transcode.admit_wanted_artwork().await.expect("the poster");
        assert!(!transcode.wanted_artwork_must_yield(&poster));
        assert!(
            transcode.admit_wanted_artwork().await.is_none(),
            "no third place"
        );
        drop(film);
        // The poster still runs, and it alone is no reason to refuse a film.
        let film = transcode.admit_wanted_scrub_previews(None).await;
        assert!(film.is_some(), "film_has_the_lane={film_has_the_lane}");
        drop((film, poster, job));
    }
    let budget = transcode.software_budget().await;
    let qualification = transcode
        .admissions()
        .try_admit_software(budget, 1, Priority::Companion)
        .expect("a thread");
    assert!(transcode.admit_wanted_artwork().await.is_none());
    drop(qualification);
    let poster = transcode.admit_wanted_artwork().await.expect("the poster");
    let leave = async {
        while !transcode.wanted_artwork_must_yield(&poster) {
            tokio::task::yield_now().await;
        }
        drop(poster);
    };
    let (scan, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(transcode.admit_interactive_library(), leave)
    })
    .await
    .expect("asked to leave");
    assert!(scan.is_some());
}

#[tokio::test]
async fn a_node_takes_a_film_unless_it_has_a_viewer_or_another_film() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let transcode = Arc::clone(&fixture.sweep.deps.transcode);
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    let film = fixture.file.id;
    assert!(can_make_here(&previews, &fixture.file).await);
    assert!(previews.is_free_for(&transcode, film));
    let playing = transcode.admissions().try_acquire(1, Priority::Live);
    assert!(!previews.is_free_for(&transcode, film), "a viewer is here");
    drop(playing);
    // The sweep's own run for nobody makes way, so it does not count.
    let idle = transcode.admit_scrub_previews().await.expect("idle");
    assert!(!previews.is_free_for(&transcode, film));
    let running = Running::start(&previews);
    assert!(previews.is_free_for(&transcode, film));
    drop((running, idle));
    previews.want(film);
    assert!(previews.is_free_for(&transcode, film));
    assert!(!previews.is_free_for(&transcode, film + 1), "one at a time");
    let stopped = CancellationToken::new();
    stopped.cancel();
    fixture.sweep.turn(&stopped).await;
    assert!(fixture.sweep.build.is_some());
    assert!(
        !previews.is_free_for(&transcode, film + 1),
        "between runs too"
    );
    assert!(previews.is_free_for(&transcode, film));
    let mut gone = fixture.file.clone();
    gone.path = "/nonexistent/film.mkv".into();
    assert!(!can_make_here(&previews, &gone).await, "no mount");
}

#[test]
fn a_film_looks_for_a_node_once_in_a_while() {
    let previews = ScrubPreviews::new(Path::new("/nonexistent"));
    assert!(previews.may_place(1));
    assert!(!previews.may_place(1));
    assert!(previews.may_place(2));
}

#[tokio::test]
async fn two_opened_films_take_turns() {
    let Some(mut fixture) = fixture(3000, CLOSED_GOPS).await else {
        return;
    };
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    let (_base, second) = second_library(&fixture).await;
    let first = fixture.file.id;
    let stopped = CancellationToken::new();
    stopped.cancel();
    let at_hand = |sweep: &Sweep| sweep.build.as_ref().map(|build| build.file.id);
    previews.want(first);
    fixture.sweep.turn(&stopped).await;
    assert_eq!(at_hand(&fixture.sweep), Some(first));
    // Its own player asking again changes nothing.
    previews.want(first);
    fixture.sweep.turn(&stopped).await;
    assert_eq!(at_hand(&fixture.sweep), Some(first));
    assert!(fixture.sweep.aside.is_empty());
    previews.want(second.id);
    for turn in [second.id, first, second.id, first] {
        fixture.sweep.turn(&stopped).await;
        assert_eq!(at_hand(&fixture.sweep), Some(turn));
        assert_eq!(fixture.sweep.aside.len(), 1);
    }
    let transcode = &fixture.sweep.deps.transcode;
    for film in [first, second.id] {
        assert!(previews.is_free_for(transcode, film), "kept here");
    }
}

#[tokio::test]
async fn an_opened_film_leaves_for_a_stream_that_was_refused_once_and_went_away() {
    let Some(fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let transcode = &fixture.sweep.deps.transcode;
    let admissions = transcode.admissions();
    let budget = transcode.software_budget().await;
    let turn = transcode.wanted_scrub_previews_turn(LANE_WAIT).await;
    let admission = transcode
        .admit_wanted_scrub_previews(turn)
        .await
        .expect("thread");
    // A successor that fits is prepared beside the pictures.
    let successor = admissions.try_admit_software(budget, 1, Priority::Speculative);
    assert_eq!(successor.is_some(), budget > 1);
    if successor.is_some() {
        assert!(!transcode.wanted_scrub_previews_must_wait());
    }
    drop(successor);
    // A restart that asks once for every thread, and does not queue.
    assert!(admissions
        .try_admit_software(budget, budget, Priority::Live)
        .is_none());
    let shutdown = CancellationToken::new();
    let never = std::future::pending::<()>();
    tokio::time::timeout(
        Duration::from_secs(2),
        fixture
            .sweep
            .wait_to_yield(&admission, true, never, &shutdown),
    )
    .await
    .expect("noticed although nobody waits");
    drop(admission);
    assert!(
        transcode
            .wanted_scrub_previews_turn(LANE_WAIT)
            .await
            .is_none(),
        "the stream may come back"
    );
}

#[tokio::test]
async fn a_closed_root_is_tried_again_in_time_while_somebody_plays() {
    let Some(mut fixture) = fixture(3000, CLOSED_GOPS).await else {
        return;
    };
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    let transcode = Arc::clone(&fixture.sweep.deps.transcode);
    let stopped = CancellationToken::new();
    stopped.cancel();
    previews.want(fixture.file.id);
    fixture.sweep.turn(&stopped).await;
    let build = fixture.sweep.build.take().expect("begun");
    let playing = transcode.admissions().try_acquire(1, Priority::Live);
    fixture.sweep.put_aside(build, WANTED_BUSY).await;
    let (pause, _) = fixture.sweep.turn(&stopped).await;
    assert!(pause <= WANTED_BUSY && pause > WANTED_BUSY / 2, "{pause:?}");
    assert!(
        locked(&previews.engaged).is_empty(),
        "another film may be made meanwhile"
    );
    drop(playing);
}

#[tokio::test]
async fn an_opened_film_takes_a_place_aside_from_one_nobody_opened() {
    let Some(mut fixture) = fixture(3000, CLOSED_GOPS).await else {
        return;
    };
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    let stopped = CancellationToken::new();
    stopped.cancel();
    let wait = Duration::from_secs(60);
    for wanted in std::iter::once(false).chain([true; ASIDE_MAX]) {
        previews.want(fixture.file.id);
        fixture.sweep.turn(&stopped).await;
        let mut build = fixture.sweep.build.take().expect("begun");
        build.wanted = wanted;
        build.file.id += 100 + i64::try_from(fixture.sweep.aside.len()).expect("few");
        fixture.sweep.put_aside(build, wait).await;
    }
    assert_eq!(fixture.sweep.aside.len(), ASIDE_MAX);
    assert!(fixture.sweep.aside.iter().all(|aside| aside.build.wanted));
    assert!(fixture.sweep.recheck.is_empty());
    // One more waits its time; it is not asked for again at once.
    previews.want(fixture.file.id);
    fixture.sweep.turn(&stopped).await;
    let build = fixture.sweep.build.take().expect("begun");
    fixture.sweep.put_aside(build, wait).await;
    assert_eq!(fixture.sweep.recheck.len(), 1);
    assert!(!fixture.sweep.is_asked());
}

#[tokio::test]
async fn a_film_another_node_is_making_is_looked_at_again_in_case_it_stops() {
    let Some(mut fixture) = fixture(70, CLOSED_GOPS).await else {
        return;
    };
    let previews = Arc::clone(&fixture.sweep.deps.previews);
    let mut set = HeldSet {
        manifest: manifest(&generation(&fixture.file), 25, 100),
        idle_ms: 0,
    };
    let held = |set: &HeldSet| vec![("node-b".to_owned(), set.clone())];
    *fixture.host.0.lock().expect("peers") = held(&set);
    let shutdown = CancellationToken::new();
    previews.want(fixture.file.id);
    fixture.sweep.turn(&shutdown).await;
    assert_eq!(previews.snapshot().sets_built, 0, "left to the other node");
    set.idle_ms = GROWING_MS;
    *fixture.host.0.lock().expect("peers") = held(&set);
    for (_, due) in &mut fixture.sweep.recheck {
        *due = Instant::now();
    }
    assert!(turns_until(&mut fixture, 1).await);
    assert_eq!(previews.snapshot().sets_built, 1, "it stopped");
}
