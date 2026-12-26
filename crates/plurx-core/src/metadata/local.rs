//! Local artwork for `home` libraries.
//!
//! Home libraries never call a provider (docs/features/HOMEVIDEO-PLAN.md §2) — there
//! is nothing to match "Christmas 2019.mp4" against, and a false match would
//! be worse than nothing. Their "enrichment" is entirely local: art already
//! sitting beside the file wins, otherwise ffmpeg grabs a frame.
//!
//! Generated artwork goes in the artwork cache, exactly like a TMDB poster —
//! never next to the media. ARCHITECTURE §8's "plurx never writes to media
//! storage" is why local art found on disk is *copied into* the cache rather
//! than referenced in place: the image server still touches only one
//! directory.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::domain::{ItemKind, MetadataPatch};
use crate::store::{PublicationStore, Store};

/// Thumbnail width. Matches the TMDB poster bucket (`w500`) so the grid mixes
/// home and movie cards without a visible quality step.
const THUMB_WIDTH: i64 = 500;

/// The ffmpeg binary; overridable via `PLURX_FFMPEG` for jellyfin-ffmpeg or a
/// pinned path — same convention as the transcoder and prober.
fn ffmpeg_bin() -> String {
    crate::process::media_tool_bin("ffmpeg", std::env::var("PLURX_FFMPEG").ok())
}

/// Recreate already-published Home artwork on this node without changing the
/// replicated catalogue row. This is the cluster materializer path: only a
/// voter that can read the local media can succeed, and its work remains
/// node-local.
pub async fn materialize_item_artwork(
    store: &dyn Store,
    artwork_dir: &Path,
    item_id: i64,
    expected: &[String],
) -> bool {
    let publisher = PublicationStore::unfenced(store);
    let Ok(Some(mut item)) = store.get_item(item_id).await else {
        return false;
    };
    let published = item
        .poster_path
        .iter()
        .chain(item.backdrop_path.iter())
        .cloned()
        .collect::<Vec<_>>();
    if published.is_empty() {
        return false;
    }
    if item.kind == ItemKind::Folder {
        let Ok(children) = store.get_item_children(item.id).await else {
            return false;
        };
        for child in &children {
            let Some(path) = first_file_path(store, child.id).await else {
                continue;
            };
            let Some(directory) = path.parent() else {
                continue;
            };
            if let Some(name) = adopt_folder_art(
                &publisher,
                artwork_dir,
                item.id,
                directory,
                Some(&published),
            )
            .await
            {
                return expected.contains(&name)
                    && cached_file_is_complete(artwork_dir, &name).await;
            }
            break;
        }
        let Some(source) = children.into_iter().find(|child| {
            child
                .poster_path
                .as_ref()
                .is_some_and(|poster| published.contains(poster))
                && matches!(child.kind, ItemKind::Video | ItemKind::Photo)
        }) else {
            return false;
        };
        item = source;
    }
    if !matches!(item.kind, ItemKind::Video | ItemKind::Photo) {
        return false;
    }
    let Some(path) = first_file_path(store, item.id).await else {
        return false;
    };
    if let Some(name) =
        adopt_local_art(&publisher, artwork_dir, item.id, &path, Some(&published)).await
    {
        return expected.contains(&name) && cached_file_is_complete(artwork_dir, &name).await;
    }
    let Some(generated) = generate_thumb(
        &publisher,
        artwork_dir,
        item.id,
        &path,
        item.kind,
        duration(store, item.id).await,
        Some(&published),
    )
    .await
    else {
        return false;
    };
    expected.contains(&generated) && cached_file_is_complete(artwork_dir, &generated).await
}

async fn cached_file_is_complete(artwork_dir: &Path, filename: &str) -> bool {
    tokio::fs::metadata(artwork_dir.join(filename))
        .await
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct LocalArtReport {
    /// Posters copied from art found next to the media.
    pub adopted: usize,
    /// Posters generated with ffmpeg (frame grabs and photo thumbnails).
    pub generated: usize,
    /// Folders that inherited a child's poster.
    pub inherited: usize,
    pub errors: usize,
}

/// Give every item in a home library a poster. Failures are non-fatal and
/// counted — the same posture as artwork downloads: one unreadable file must
/// not stop the rest of a 2,000-photo import from getting thumbnails.
///
/// `only` restricts the pass to specific item ids — what a targeted scan just
/// placed, plus the folders above them, so importing one evening's clips does
/// not re-walk the whole library. `None` is every item, exactly as before.
pub async fn enrich_home_library(
    store: &dyn Store,
    artwork_dir: &Path,
    library_id: i64,
    force: bool,
    only: Option<&[i64]>,
) -> LocalArtReport {
    enrich_home_library_with_publication(
        &PublicationStore::unfenced(store),
        artwork_dir,
        library_id,
        force,
        only,
    )
    .await
}

pub async fn enrich_home_library_with_publication(
    store: &PublicationStore<'_>,
    artwork_dir: &Path,
    library_id: i64,
    force: bool,
    only: Option<&[i64]>,
) -> LocalArtReport {
    let mut report = LocalArtReport::default();
    if let Err(e) = tokio::fs::create_dir_all(artwork_dir).await {
        tracing::error!(dir = %artwork_dir.display(), error = %e, "cannot create artwork dir");
        report.errors += 1;
        return report;
    }
    let items = match store.items_needing_artwork(library_id, force, only).await {
        Ok(items) => items,
        Err(e) => {
            tracing::error!(error = %e, "listing home items needing artwork");
            report.errors += 1;
            return report;
        }
    };

    // Folders come last from the store query, so by the time one is handled
    // its children already have the poster it inherits.
    for item in items {
        if crate::process::bounded::check_cancellation().is_err() {
            break;
        }
        let poster = match item.kind {
            ItemKind::Folder => match folder_poster(store, artwork_dir, item.id).await {
                Some(name) => {
                    report.inherited += 1;
                    Some(name)
                }
                None => None,
            },
            ItemKind::Video | ItemKind::Photo => {
                let Some(path) = first_file_path(store.raw(), item.id).await else {
                    continue;
                };
                match adopt_local_art(store, artwork_dir, item.id, &path, None).await {
                    Some(name) => {
                        report.adopted += 1;
                        Some(name)
                    }
                    None => {
                        match generate_thumb(
                            store,
                            artwork_dir,
                            item.id,
                            &path,
                            item.kind,
                            duration(store.raw(), item.id).await,
                            None,
                        )
                        .await
                        {
                            Some(name) => {
                                report.generated += 1;
                                Some(name)
                            }
                            None => {
                                report.errors += 1;
                                None
                            }
                        }
                    }
                }
            }
            _ => None,
        };
        let Some(poster) = poster else { continue };
        if let Err(e) = store
            .apply_metadata(
                item.id,
                &MetadataPatch {
                    poster_path: Some(poster),
                    ..Default::default()
                },
            )
            .await
        {
            tracing::warn!(item = item.id, error = %e, "recording local poster");
            report.errors += 1;
        }
    }

    tracing::info!(
        adopted = report.adopted,
        generated = report.generated,
        inherited = report.inherited,
        errors = report.errors,
        "local artwork complete"
    );
    report
}

async fn first_file_path(store: &dyn Store, item_id: i64) -> Option<PathBuf> {
    store
        .files_for_item(item_id)
        .await
        .ok()?
        .into_iter()
        .next()
        .map(|f| f.path)
}

async fn duration(store: &dyn Store, item_id: i64) -> Option<i64> {
    store
        .files_for_item(item_id)
        .await
        .ok()?
        .into_iter()
        .next()
        .and_then(|f| f.duration_ms)
}

/// Art the owner already put next to the media wins over anything we could
/// generate (REQ-META-4's spirit): `<stem>-thumb.jpg`/`-poster.jpg` for a
/// file. Copied into the cache under the usual `{item_id}-poster.*` name.
async fn adopt_local_art(
    store: &PublicationStore<'_>,
    artwork_dir: &Path,
    item_id: i64,
    media: &Path,
    expected: Option<&[String]>,
) -> Option<String> {
    let stem = media.file_stem()?.to_string_lossy().into_owned();
    let dir = media.parent()?;
    let candidates = ["-thumb", "-poster"]
        .into_iter()
        .flat_map(|suffix| {
            ["jpg", "jpeg", "png"].map(|ext| dir.join(format!("{stem}{suffix}.{ext}")))
        })
        .collect();
    let candidate = first_existing_file(candidates).await?;
    copy_into_cache(store, artwork_dir, item_id, &candidate, expected).await
}

/// The first of `candidates` that is a regular file. The candidates sit
/// beside the media, so the checks run on the media-I/O pool.
async fn first_existing_file(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    crate::media_io::blocking(move || candidates.into_iter().find(|candidate| candidate.is_file()))
        .await
        .ok()
        .flatten()
}

/// Local art for a folder: `poster.jpg`/`folder.jpg` inside the directory.
async fn adopt_folder_art(
    store: &PublicationStore<'_>,
    artwork_dir: &Path,
    item_id: i64,
    dir: &Path,
    expected: Option<&[String]>,
) -> Option<String> {
    let candidates = ["poster", "folder"]
        .into_iter()
        .flat_map(|name| ["jpg", "jpeg", "png"].map(|ext| dir.join(format!("{name}.{ext}"))))
        .collect();
    let candidate = first_existing_file(candidates).await?;
    copy_into_cache(store, artwork_dir, item_id, &candidate, expected).await
}

async fn copy_into_cache(
    store: &PublicationStore<'_>,
    artwork_dir: &Path,
    item_id: i64,
    source: &Path,
    expected: Option<&[String]>,
) -> Option<String> {
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("jpg")
        .to_lowercase();
    let bytes = read_local_art(source).await?;
    let legacy_filename = format!("{item_id}-poster.{ext}");
    let filename = if let Some(expected) = expected {
        super::matching_materialized_artwork_filename(&legacy_filename, &bytes, expected)?
    } else {
        store
            .scoped_artwork_filename(&legacy_filename, &bytes)
            .await
            .ok()?
    };
    match crate::fs_secure::atomic_write_child(artwork_dir, &filename, &bytes).await {
        Ok(()) => Some(filename),
        Err(e) => {
            tracing::warn!(source = %source.display(), error = %e, "copying local artwork");
            None
        }
    }
}

/// Grab a frame (video) or scale the still (photo) into the artwork cache.
///
/// `-ss` goes *before* `-i` so ffmpeg fast-seeks the input: decoding a 2 GB
/// clip from zero to reach the 20% mark would make a first scan glacial.
///
/// HDR phone footage grabs washed out — there is no tone-map in this
/// pipeline. Accepted for v1: it's a thumbnail. The transcode path's
/// tone-map filter can be reused here later if it grates.
async fn generate_thumb(
    store: &PublicationStore<'_>,
    artwork_dir: &Path,
    item_id: i64,
    media: &Path,
    kind: ItemKind,
    duration_ms: Option<i64>,
    expected: Option<&[String]>,
) -> Option<String> {
    let ffmpeg = ffmpeg_bin();
    generate_thumb_with(
        Some(store),
        OsStr::new(&ffmpeg),
        ThumbnailRequest {
            artwork_dir,
            item_id,
            media,
            kind,
            duration_ms,
            expected,
        },
    )
    .await
}

struct ThumbnailRequest<'a> {
    artwork_dir: &'a Path,
    item_id: i64,
    media: &'a Path,
    kind: ItemKind,
    duration_ms: Option<i64>,
    expected: Option<&'a [String]>,
}

/// One frame needs one thread: more decoded no faster and took two to four
/// times the memory, and the scan claims a single thread (`plurxd-admission`,
/// `LIBRARY_SCAN_THREADS`). `-threads` goes before `-i`, for the decoder.
fn thumb_args(media: &Path, kind: ItemKind, duration_ms: Option<i64>) -> Vec<std::ffi::OsString> {
    use std::ffi::OsString;
    let mut args: Vec<OsString> = [
        "-nostdin",
        "-v",
        "error",
        "-filter_threads",
        "1",
        "-threads",
        "1",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    if kind == ItemKind::Video {
        args.extend([
            OsString::from("-ss"),
            OsString::from(format!("{:.3}", seek_seconds(duration_ms))),
        ]);
    }
    args.extend([OsString::from("-i"), media.as_os_str().to_owned()]);
    args.extend(["-frames:v", "1", "-vf"].into_iter().map(OsString::from));
    args.push(OsString::from(format!("scale=w={THUMB_WIDTH}:h=-2")));
    args.extend(
        [
            "-q:v",
            "4",
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "pipe:1",
        ]
        .into_iter()
        .map(OsString::from),
    );
    args
}

async fn generate_thumb_with(
    store: Option<&PublicationStore<'_>>,
    ffmpeg: &OsStr,
    request: ThumbnailRequest<'_>,
) -> Option<String> {
    let ThumbnailRequest {
        artwork_dir,
        item_id,
        media,
        kind,
        duration_ms,
        expected,
    } = request;
    let args = thumb_args(media, kind, duration_ms);
    let output = match crate::process::bounded::output(
        ffmpeg,
        &args,
        std::time::Duration::from_secs(30),
        super::MAX_ARTWORK_BYTES.saturating_add(1) as usize,
        crate::process::ChildWork::background("library scan thumbnail"),
    )
    .await
    {
        Ok(output) if output.status.success() => output,
        Ok(output) => {
            tracing::warn!(path = %media.display(), status = %output.status, "thumbnail generation failed");
            return None;
        }
        Err(error) => {
            tracing::warn!(path = %media.display(), %error, "thumbnail generation failed");
            return None;
        }
    };
    let bytes = output.stdout;
    if bytes.is_empty() || bytes.len() as u64 > super::MAX_ARTWORK_BYTES {
        tracing::warn!(path = %media.display(), "thumbnail output exceeded its bounded pipe");
        return None;
    }
    let legacy_filename = format!("{item_id}-poster.jpg");
    let filename = match (store, expected) {
        (Some(_), Some(expected)) => {
            super::matching_materialized_artwork_filename(&legacy_filename, &bytes, expected)?
        }
        (Some(store), None) => {
            match store
                .scoped_artwork_filename(&legacy_filename, &bytes)
                .await
            {
                Ok(filename) => filename,
                Err(error) => {
                    tracing::warn!(item = item_id, %error, "fencing generated local artwork");
                    return None;
                }
            }
        }
        (None, _) => format!("{item_id}-poster.jpg"),
    };
    let published = crate::fs_secure::atomic_write_child(artwork_dir, &filename, &bytes).await;
    match published {
        Ok(()) => Some(filename),
        Err(error) => {
            tracing::warn!(item = item_id, %error, "publishing generated local artwork");
            None
        }
    }
}

async fn read_local_art(path: &Path) -> Option<Vec<u8>> {
    let bytes = crate::fs_secure::read_bounded_regular(path, super::MAX_ARTWORK_BYTES)
        .await
        .ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

/// Where to grab the frame: 20% in, clamped to [1 s, 300 s]. The opening
/// second of home video is usually a lens cap or a floor.
fn seek_seconds(duration_ms: Option<i64>) -> f64 {
    match duration_ms {
        Some(ms) if ms > 0 => ((ms as f64 / 1000.0) * 0.2).clamp(1.0, 300.0),
        // Unknown duration (probe failed): 5 s is far enough in to be a real
        // frame and near enough to exist in a short clip.
        _ => 5.0,
    }
}

/// A folder wears its own `poster.jpg` if it has one, else the poster of its
/// first child by recorded date. Cheap, deterministic, good enough.
async fn folder_poster(
    store: &PublicationStore<'_>,
    artwork_dir: &Path,
    folder_id: i64,
) -> Option<String> {
    let children = store.raw().get_item_children(folder_id).await.ok()?;
    // Any child's file tells us which directory this folder mirrors.
    for child in &children {
        if let Some(path) = first_file_path(store.raw(), child.id).await {
            if let Some(dir) = path.parent() {
                if let Some(name) = adopt_folder_art(store, artwork_dir, folder_id, dir, None).await
                {
                    return Some(name);
                }
            }
            break;
        }
    }
    // get_item_children orders folders first, then media by recorded date, so
    // this is "the first child by date" — and its poster was written earlier
    // in this same pass. A folder holding only subfolders stays posterless in
    // v1; the grid falls back to a plain card.
    children
        .into_iter()
        .filter(|c| c.kind != ItemKind::Folder)
        .find_map(|c| c.poster_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::domain::{LibraryKind, NewLibrary};
    use crate::scan::scan_library;
    use crate::store::{LibraryStore, MediaStore, SqliteStore};

    fn canonical_tempdir() -> tempfile::TempDir {
        let root = std::fs::canonicalize(std::env::temp_dir())
            .expect("canonical system temporary directory");
        tempfile::tempdir_in(root).expect("temporary directory")
    }

    /// Make a real (tiny) clip with ffmpeg. Returns false when ffmpeg isn't
    /// installed, so the suite degrades to "not run here" rather than "broken".
    async fn make_clip(path: &Path, seconds: &str) -> bool {
        let ffmpeg = ffmpeg_bin();
        let status = tokio::process::Command::new(&ffmpeg)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc=size=320x240:rate=10:duration={seconds}"))
            .args(["-pix_fmt", "yuv420p"])
            .arg(path)
            .status()
            .await;
        match status {
            Ok(s) if s.success() => true,
            Ok(_) => false,
            Err(e) => {
                eprintln!(
                    "skipping: cannot run `{ffmpeg}` ({e}) — install ffmpeg to run this test"
                );
                false
            }
        }
    }

    #[tokio::test]
    async fn home_artwork_adopts_generates_and_inherits() {
        let dir = canonical_tempdir();
        let media = dir.path().join("media/2019");
        std::fs::create_dir_all(&media).expect("mkdir");
        if !make_clip(&media.join("Beach.mp4"), "2").await {
            return;
        }
        // A second clip with art already sitting next to it — that wins.
        if !make_clip(&media.join("Sandcastle.mp4"), "2").await {
            return;
        }
        let sidecar_art = media.join("Sandcastle-thumb.jpg");
        std::fs::write(&sidecar_art, b"pretend-jpeg-bytes").expect("art");

        let artwork = dir.path().join("artwork");
        let store = SqliteStore::open_in_memory().expect("store");
        let lib = store
            .create_library(&NewLibrary {
                name: "Home".into(),
                kind: LibraryKind::Home,
                paths: vec![dir.path().join("media")],
                anime: false,
            })
            .await
            .expect("lib");
        scan_library(&store, &lib).await.expect("scan");

        let report = enrich_home_library(&store, &artwork, lib.id, false, None).await;
        assert_eq!(report.errors, 0, "report: {report:?}");
        assert_eq!(report.generated, 1, "one frame grab");
        assert_eq!(report.adopted, 1, "one adopted sidecar image");
        assert_eq!(report.inherited, 1, "the folder took a child's poster");

        let page = store
            .list_top_items(lib.id, ItemSort::Title, 0, 10)
            .await
            .expect("list");
        let folder = &page.items[0];
        assert_eq!(folder.kind, ItemKind::Folder);
        let children = store.get_item_children(folder.id).await.expect("children");
        for child in &children {
            let poster = child.poster_path.clone().expect("poster");
            assert!(
                artwork.join(&poster).is_file(),
                "poster {poster} must live in the artwork cache, never beside the media"
            );
        }
        // Art found on disk is copied in, byte for byte — not linked.
        let adopted = children
            .iter()
            .find(|c| c.title == "Sandcastle")
            .and_then(|c| c.poster_path.clone())
            .expect("adopted poster");
        assert_eq!(
            std::fs::read(artwork.join(&adopted)).expect("read"),
            std::fs::read(&sidecar_art).expect("read source"),
            "the owner's own art wins over a frame grab"
        );
        std::fs::remove_file(artwork.join(&adopted)).expect("delete adopted poster");
        let adopted_item = children
            .iter()
            .find(|child| child.title == "Sandcastle")
            .expect("adopted item");
        assert!(
            !materialize_item_artwork(
                &store,
                &artwork,
                adopted_item.id,
                &["stale-generation.jpg".to_owned()],
            )
            .await,
            "a stale snapshot must not claim the rebuilt generation"
        );
        assert!(
            artwork.join(&adopted).is_file(),
            "a stale caller must leave the final generation for the fenced grace sweep"
        );
        let competing_writer = super::super::reserve_artwork_publication(artwork.join(&adopted))
            .expect("the next writer acquires the same final-name slot");
        assert!(artwork.join(&adopted).is_file());
        drop(competing_writer);
        // The folder inherited its first child's poster.
        assert!(folder
            .poster_path
            .as_ref()
            .is_none_or(|p| artwork.join(p).is_file()));
        let folder_after = store
            .get_item(folder.id)
            .await
            .expect("get")
            .expect("present");
        assert!(folder_after.poster_path.is_some());

        let stale_inherited = folder_after.poster_path.expect("inherited poster");
        let current_inherited = children
            .iter()
            .filter_map(|child| child.poster_path.as_ref())
            .find(|poster| poster.as_str() != stale_inherited.as_str())
            .expect("a second child generation")
            .clone();
        store
            .apply_metadata(
                folder.id,
                &MetadataPatch {
                    poster_path: Some(current_inherited.clone()),
                    ..Default::default()
                },
            )
            .await
            .expect("advance inherited folder generation");
        std::fs::remove_file(artwork.join(&current_inherited))
            .expect("delete current inherited poster");
        assert!(
            !materialize_item_artwork(
                &store,
                &artwork,
                folder.id,
                std::slice::from_ref(&stale_inherited),
            )
            .await,
            "a stale folder request must not claim the reread child generation"
        );
        assert!(
            artwork.join(&current_inherited).is_file(),
            "stale repair still restores the current inherited child generation"
        );

        std::fs::write(media.join("folder.jpg"), b"folder-owned-art").expect("folder art");
        let folder_refresh =
            enrich_home_library(&store, &artwork, lib.id, true, Some(&[folder.id])).await;
        assert_eq!(folder_refresh.inherited, 1);
        let folder_owned = store
            .get_item(folder.id)
            .await
            .expect("get")
            .expect("present")
            .poster_path
            .expect("folder-owned poster");
        std::fs::remove_file(artwork.join(&folder_owned)).expect("delete folder poster");
        assert!(
            materialize_item_artwork(
                &store,
                &artwork,
                folder.id,
                std::slice::from_ref(&folder_owned)
            )
            .await,
            "folder sidecar art must rematerialize without a catalogue write"
        );
        assert_eq!(
            store
                .get_item(folder.id)
                .await
                .expect("get")
                .expect("present")
                .poster_path,
            Some(folder_owned.clone())
        );
        assert_eq!(
            std::fs::read(artwork.join(folder_owned)).expect("folder bytes"),
            b"folder-owned-art"
        );

        let beach = children
            .iter()
            .find(|child| child.title == "Beach")
            .expect("generated child");
        let beach_poster = beach.poster_path.clone().expect("generated poster");
        std::fs::remove_file(artwork.join(&beach_poster)).expect("delete cached poster");
        assert!(
            materialize_item_artwork(
                &store,
                &artwork,
                beach.id,
                std::slice::from_ref(&beach_poster)
            )
            .await,
            "a capable voter must recreate deleted local bytes"
        );
        assert!(artwork.join(&beach_poster).is_file());
        assert_eq!(
            store
                .get_item(beach.id)
                .await
                .expect("get")
                .expect("present")
                .poster_path,
            Some(beach_poster),
            "node-local repair must not republish the replicated path"
        );

        // Nothing is left needing artwork, so a second pass is a no-op.
        let again = enrich_home_library(&store, &artwork, lib.id, false, None).await;
        assert_eq!(
            (
                again.generated,
                again.adopted,
                again.inherited,
                again.errors
            ),
            (0, 0, 0, 0),
            "a rescan must not re-encode every thumbnail"
        );
    }

    use crate::domain::ItemSort;

    #[test]
    fn seek_is_a_fifth_in_and_clamped() {
        // 100 s clip → 20 s.
        assert!((seek_seconds(Some(100_000)) - 20.0).abs() < f64::EPSILON);
        // Very short clip → the 1 s floor, not 0.2 s.
        assert!((seek_seconds(Some(2_000)) - 1.0).abs() < f64::EPSILON);
        // Very long clip → the 300 s ceiling.
        assert!((seek_seconds(Some(10_000_000)) - 300.0).abs() < f64::EPSILON);
        // Unknown duration → 5 s.
        assert!((seek_seconds(None) - 5.0).abs() < f64::EPSILON);
        assert!((seek_seconds(Some(0)) - 5.0).abs() < f64::EPSILON);
    }

    #[test]
    fn a_thumbnail_decodes_and_scales_on_the_one_thread_its_scan_claims() {
        for kind in [ItemKind::Video, ItemKind::Photo] {
            let args = thumb_args(Path::new("in"), kind, None);
            let input = args.iter().position(|arg| arg == "-i").expect("an input");
            for bound in ["-threads", "-filter_threads"] {
                assert!(
                    args[..input].windows(2).any(|pair| pair == [bound, "1"]),
                    "{bound} is missing before the input: {args:?}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_a_thumbnail_reaps_the_encoder() {
        use std::num::NonZeroU32;
        use std::time::Duration;

        let dir = canonical_tempdir();
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/metadata/fixtures/ffmpeg-partial-thumbnail");
        let pid_file = dir.path().join("encoder.pid");
        let task_artwork = dir.path().to_path_buf();
        let task_media = dir.path().join("video.mp4");
        let task = tokio::spawn(async move {
            generate_thumb_with(
                None,
                script.as_os_str(),
                ThumbnailRequest {
                    artwork_dir: &task_artwork,
                    item_id: 7,
                    media: &task_media,
                    kind: ItemKind::Video,
                    duration_ms: Some(10_000),
                    expected: None,
                },
            )
            .await
        });
        // Generous on purpose. This bounds how long the test waits for a
        // fixture process to appear, not how quickly the product must do
        // anything — no product behaviour is faster or slower for the number
        // being 1 or 30. A one-second bound made it a load test of whatever
        // else the runner happened to be building, and it failed on CI while
        // passing on every developer machine, which is the worst of both:
        // no signal, and a red build that teaches people to re-run.
        let pid_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let pid = loop {
            let published = std::fs::read_to_string(&pid_file).ok();
            if let Some(value) =
                published.and_then(|value| value.strip_suffix('\n')?.parse::<NonZeroU32>().ok())
            {
                break value.to_string();
            }
            assert!(
                tokio::time::Instant::now() < pid_deadline,
                "fixture encoder never recorded its pid"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert!(
            !dir.path().join("7-poster.jpg").exists(),
            "a partial encoder output became visible at the published name"
        );
        task.abort();
        assert!(task
            .await
            .expect_err("aborted encoder completed")
            .is_cancelled());
        assert!(
            std::fs::read_dir(dir.path())
                .expect("artwork entries")
                .all(|entry| !entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .contains(".tmp.jpg")),
            "cancelled thumbnail left temporary artwork"
        );
        let reap_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let running = std::process::Command::new("kill")
                .args(["-0", &pid])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !running {
                break;
            }
            if tokio::time::Instant::now() >= reap_deadline {
                let _ = std::process::Command::new("kill")
                    .args(["-9", &pid])
                    .status();
                panic!("cancelled thumbnail encoder {pid} remained alive");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
