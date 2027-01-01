//! Existing-caption translation is independent of speech inference. Its jobs
//! use the shared durable queue, CPU pool and acquired-caption delivery path.
pub mod api;
pub(crate) mod artifacts;
pub(crate) mod config;
pub(crate) mod engine;
pub mod head;
pub mod manager;
pub mod text;
mod tokenizer;
mod weights;

pub trait SubtitleAccess: Sync {
    fn open_access(&self) -> crate::subtitle_source::StoreAccess;
}

pub struct TextWorker<'a> {
    pub local: crate::subtitle_translation::LocalWorker<'a>,
    pub subs_dir: &'a std::path::Path,
    pub source: &'a dyn SubtitleAccess,
}

use crate::api_error::ApiError;
use plurx_core::{
    domain::MediaFile,
    fs_secure::{local_file_identity, FileIdentity},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    sync::{Arc, LazyLock},
};
use tokio_util::sync::CancellationToken;
pub(crate) const MODEL_ID: &str = "opus-mt-mul-en";
pub(crate) const ADAPTER_CONTRACT: &str = "candle-marian-0.11-v1";
pub(crate) const CATALOG_REVISION: &str = "plurx-marian-mul-en-v1";
const MAX_INPUT: usize = 1024 * 1024;
// Release images are much smaller; retain room for instrumented debug/test
// images while giving every cold-cache hash a finite regular-file read budget.
const MAX_ENGINE_IDENTITY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
type EngineIdentityCache = Arc<tokio::sync::Mutex<Option<(FileIdentity, String)>>>;
static ENGINE: LazyLock<EngineIdentityCache> =
    LazyLock::new(|| Arc::new(tokio::sync::Mutex::new(None)));

fn engine_file_identity(held: &std::fs::File) -> Result<FileIdentity, String> {
    if !held
        .metadata()
        .map_err(|_| "engine_unavailable".to_owned())?
        .is_file()
    {
        return Err("engine_unavailable".to_owned());
    }
    let identity = local_file_identity(held).map_err(|_| "engine_unavailable".to_owned())?;
    if identity.size == 0 || identity.size > MAX_ENGINE_IDENTITY_BYTES {
        return Err("engine_unavailable".to_owned());
    }
    Ok(identity)
}

fn read_engine_digest(reader: impl Read, expected_bytes: u64) -> Result<String, String> {
    if expected_bytes == 0 || expected_bytes > MAX_ENGINE_IDENTITY_BYTES {
        return Err("engine_unavailable".to_owned());
    }
    let mut hash = Sha256::new();
    let mut total = 0_u64;
    let mut buffer = [0_u8; 128 * 1024];
    // A concurrently growing file cannot postpone EOF indefinitely. One extra
    // byte distinguishes growth from the exact immutable length we accepted.
    let mut input = reader.take(expected_bytes + 1);
    loop {
        let count = input
            .read(&mut buffer)
            .map_err(|_| "engine_unavailable".to_owned())?;
        if count == 0 {
            break;
        }
        total += count as u64;
        hash.update(&buffer[..count]);
    }
    if total != expected_bytes {
        return Err("engine_changed".to_owned());
    }
    Ok(hex::encode(hash.finalize()))
}

fn hash_engine_file(mut held: std::fs::File, identity: FileIdentity) -> Result<String, String> {
    if engine_file_identity(&held)? != identity {
        return Err("engine_changed".to_owned());
    }
    let digest = read_engine_digest(&mut held, identity.size)?;
    if local_file_identity(&held).ok() != Some(identity) {
        return Err("engine_changed".to_owned());
    }
    Ok(digest)
}

async fn cached_engine_identity(
    held: std::fs::File,
    cache: EngineIdentityCache,
    hasher: impl FnOnce(std::fs::File, FileIdentity) -> Result<String, String> + Send + 'static,
) -> Result<(FileIdentity, String), String> {
    let mut cache = cache.lock_owned().await;
    // Waiting for another hash may span an artifact change; inspect the held
    // inode only after acquiring serialization, before considering a cache hit.
    let identity = engine_file_identity(&held)?;
    if let Some((_, digest)) = cache.as_ref().filter(|(prior, _)| *prior == identity) {
        return Ok((identity, digest.clone()));
    }
    tokio::task::spawn_blocking(move || {
        // The worker owns both serialization and publication. Cancelling its
        // requester abandons only the wait, never releases the permit early.
        let digest = hasher(held, identity)?;
        *cache = Some((identity, digest.clone()));
        Ok((identity, digest))
    })
    .await
    .map_err(|_| "engine_unavailable".to_owned())?
}

pub(crate) async fn engine_identity() -> Result<(String, String), String> {
    let path = std::env::current_exe()
        .map_err(|_| "engine_unavailable".to_owned())?
        .canonicalize()
        .map_err(|_| "engine_unavailable".to_owned())?;
    let held = plurx_core::fs_secure::open_read_nofollow(&path)
        .await
        .map_err(|_| "engine_unavailable".to_owned())?
        .into_std()
        .await;
    let (identity, digest) = cached_engine_identity(held, ENGINE.clone(), hash_engine_file).await?;
    Ok((
        digest,
        crate::subtitle_models::artifacts::identity_key(identity),
    ))
}
pub(crate) fn normalize_language(value: &str) -> Result<String, ApiError> {
    let code = crate::subtitle_transcription::normalized_language(value);
    if !artifacts::supports_language(&code) || matches!(code.as_str(), "en" | "und") {
        return Err(ApiError::typed(
            axum::http::StatusCode::BAD_REQUEST,
            "source_language_unsupported",
            "Choose an advertised source language",
        ));
    }
    Ok(code)
}
pub async fn input_bytes(
    state: &TextWorker<'_>,
    file: &MediaFile,
    index: i64,
) -> Result<Vec<u8>, String> {
    if index < 0
        || file
            .subtitle_streams
            .get(index as usize)
            .is_none_or(|track| !plurx_core::tracks::is_text_subtitle(&track.codec))
    {
        return Err("subtitle_not_text".into());
    }
    let bytes = crate::subtitles::ensure_vtt_bytes_with_store(
        state.subs_dir,
        file,
        index,
        &state.source.open_access(),
        // Read while a person's translation request waits on the answer.
        crate::process_control::ChildWork::realtime("existing subtitle translation input"),
    )
    .await?;
    checked_input(bytes)
}

fn checked_input(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    if bytes.len() > MAX_INPUT {
        return Err("subtitle_too_large".into());
    }
    text::parse(&bytes)?;
    Ok(bytes)
}

/// [`input_bytes`] without starting an extraction. `None` when the embedded
/// track has not been extracted yet; an error when it cannot be used, which
/// includes an extraction that failed a moment ago.
pub async fn cached_input_bytes(
    state: &TextWorker<'_>,
    file: &MediaFile,
    index: i64,
) -> Result<Option<Vec<u8>>, String> {
    use crate::subtitles::{read_cached_vtt_with_store, sidecar_state, SidecarState};
    match read_cached_vtt_with_store(state.subs_dir, file, index, &state.source.open_access())
        .await?
    {
        Some(bytes) => checked_input(bytes).map(Some),
        None => match sidecar_state(state.subs_dir, file, index).await {
            SidecarState::Failed => Err("subtitle_unavailable".into()),
            _ if file.downloaded_subtitle(index).is_some() => Err("subtitle_unavailable".into()),
            _ => Ok(None),
        },
    }
}
/// Claimed inference reads only already-materialized subtitle artifacts. The
/// pin protects the sidecar for the whole turn; the owned bytes remain exact
/// even if a different producer replaces its pathname. No extraction fallback.
pub(crate) async fn artifact_input_bytes(
    dir: &std::path::Path,
    file: &MediaFile,
    index: i64,
    stored: &crate::subtitle_source::StoreAccess,
    expected_sha256: &str,
) -> Result<(Vec<u8>, Option<crate::playback_cache::CachePin>), String> {
    let pin = crate::playback_cache::pin(&crate::subtitles::vtt_path(dir, file, index))
        .map_err(|_| "subtitle_unavailable".to_owned())?;
    let bytes = crate::subtitles::read_cached_vtt_with_store(dir, file, index, stored)
        .await?
        .ok_or_else(|| "subtitle_unavailable".to_owned())?;
    validate_artifact_input(bytes, expected_sha256).map(|bytes| (bytes, pin))
}

fn validate_artifact_input(bytes: Vec<u8>, expected_sha256: &str) -> Result<Vec<u8>, String> {
    if bytes.len() > MAX_INPUT {
        return Err("subtitle_too_large".into());
    }
    if hex::encode(Sha256::digest(&bytes)) != expected_sha256 {
        return Err("subtitle_changed".into());
    }
    text::parse(&bytes).map_err(|_| "subtitle_invalid".to_owned())?;
    Ok(bytes)
}

#[cfg(any(test, feature = "test-support"))]
tokio::task_local! {
    #[doc(hidden)]
    pub static TEST_WORKER_OBSERVATIONS: Vec<Value>;
}

/// Whether this process has verified the text model it would translate with.
/// Reads file metadata and the receipt only, so a waiting job can ask on every
/// pass; the bundle is hashed when a job runs.
pub(crate) async fn verified(
    state: &TextWorker<'_>,
) -> Result<bool, plurx_core::error::StoreError> {
    #[cfg(any(test, feature = "test-support"))]
    if let Ok(observations) = TEST_WORKER_OBSERVATIONS.try_with(Clone::clone) {
        return Ok(observations.iter().any(|w| w["status"] == "verified"));
    }
    let (status, _) = crate::subtitle_models::self_install::text_status(
        state.local.store.as_ref(),
        state.local.models,
        state.local.node_id,
    )
    .await?;
    Ok(status == "verified")
}

pub async fn workers(state: &TextWorker<'_>) -> Result<Vec<Value>, ApiError> {
    #[cfg(any(test, feature = "test-support"))]
    if let Ok(observations) = TEST_WORKER_OBSERVATIONS.try_with(Clone::clone) {
        return Ok(observations);
    }
    let cancel = CancellationToken::new();
    let bundle = artifacts::inspect(&state.local.models.root, &cancel).await;
    let engine = engine_identity().await;
    let receipts = state
        .local
        .store
        .subtitle_model_receipts(state.local.node_id)
        .await?;
    let ready = match (&bundle, &engine) {
        (Ok(bundle), Ok((digest, identity))) => receipts.iter().any(|r| {
            r.node_id == state.local.node_id
                && r.boot_id == state.local.models.boot_id
                && r.model_id == MODEL_ID
                && r.model_sha256 == bundle.bundle_digest
                && r.model_file_identity == bundle.identity()
                && r.adapter_contract == ADAPTER_CONTRACT
                && r.engine_sha256 == *digest
                && r.engine_file_identity == *identity
        }),
        _ => false,
    };
    let status = if ready {
        "verified"
    } else if bundle.is_ok() {
        "unverified_cache"
    } else if bundle
        .as_ref()
        .is_err_and(|e| e.contains("missing") || e.contains("not_installed"))
    {
        "missing"
    } else {
        "unknown"
    };
    Ok(vec![
        json!({"node_id":state.local.node_id,"label":state.local.node_name,"boot_id":state.local.models.boot_id,"model_id":MODEL_ID,"status":status,"reason":if ready{None}else{Some(if bundle.is_err(){"model_missing"}else{"model_unverified"})}}),
    ])
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        io::{Seek, Write},
        sync::atomic::{AtomicBool, Ordering},
        time::Duration,
    };

    #[tokio::test]
    async fn text_artifact_input_holds_verified_bounded_bytes_without_media() {
        let directory = crate::test_tempdir().expect("artifact fixture");
        let path = directory.path().join("absent-media.mkv");
        let mut file = MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 1,
            item_id: 1,
            size: 100,
            mtime: 20,
            path,
            duration_ms: Some(90_000),
            container: Some("mkv".into()),
            video_codec: Some("mpeg4".into()),
            video_codec_tag: None,
            field_order: None,
            video_profile: None,
            width: Some(320),
            height: Some(180),
            bit_depth: Some(8),
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![plurx_core::domain::SubtitleStream {
                index: 0,
                codec: "subrip".into(),
                ..Default::default()
            }],
            scanned_at: 0,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        };
        let cache = directory.path().join("captions");
        std::fs::create_dir(&cache).expect("caption cache");
        let sidecar = crate::subtitles::vtt_path(&cache, &file, 0);
        let bytes = b"WEBVTT\n\n00:00.000 --> 00:01.000\nHallo\n";
        std::fs::write(&sidecar, bytes).expect("materialized source subtitle");
        let expected = hex::encode(Sha256::digest(bytes));
        let stored =
            crate::subtitle_source::StoreAccess::new(directory.path().join("store"), false);
        let (held, _pin) = artifact_input_bytes(&cache, &file, 0, &stored, &expected)
            .await
            .expect("cached input requires no media source");
        assert_eq!(held, bytes);
        assert!(!file.path.exists());
        std::fs::write(&sidecar, b"changed").expect("replace cached bytes");
        assert_eq!(held, bytes, "inference owns immutable bounded bytes");
        assert_eq!(
            artifact_input_bytes(&cache, &file, 0, &stored, &expected)
                .await
                .err()
                .as_deref(),
            Some("subtitle_changed")
        );
        std::fs::remove_file(&sidecar).expect("evicted input");
        assert_eq!(
            artifact_input_bytes(&cache, &file, 0, &stored, &expected)
                .await
                .err()
                .as_deref(),
            Some("subtitle_unavailable"),
            "miss asks for explicit acquisition rather than extracting media"
        );
        assert_eq!(
            validate_artifact_input(vec![b'x'; MAX_INPUT + 1], &expected)
                .err()
                .as_deref(),
            Some("subtitle_too_large")
        );
        let invalid = b"not a caption".to_vec();
        let invalid_sha = hex::encode(Sha256::digest(&invalid));
        assert_eq!(
            validate_artifact_input(invalid, &invalid_sha)
                .err()
                .as_deref(),
            Some("subtitle_invalid")
        );
        let current = "WEBVTT\n\n00:00.000 --> 00:01.000\nGuten Tag\n";
        std::fs::write(&sidecar, bytes).expect("warm sidecar for the old ordinal");
        file.downloaded_subtitles
            .push(plurx_core::domain::DownloadedSubtitle {
                source_size: file.size,
                source_mtime: file.mtime,
                provider_file_id: 22,
                transcription: None,
                text_translation: None,
                language: "de".into(),
                title: "German".into(),
                hearing_impaired: false,
                forced: false,
                vtt: current.into(),
            });
        let selected = crate::subtitles::ensure_vtt_bytes_with_store(
            &cache,
            &file,
            0,
            &stored,
            crate::process_control::ChildWork::background("verify downloaded caption"),
        )
        .await
        .expect("selected catalog caption");
        assert_eq!(selected, current.as_bytes());
        let current_digest = hex::encode(Sha256::digest(&selected));
        assert_eq!(
            artifact_input_bytes(&cache, &file, 0, &stored, &current_digest)
                .await
                .expect("worker reads the same caption")
                .0,
            selected,
        );
    }

    #[tokio::test]
    async fn cancelled_engine_identity_request_retains_single_flight_and_publishes_cache() {
        let directory = tempfile::tempdir().expect("owned test directory");
        let path = directory.path().join("engine");
        std::fs::write(&path, b"hello").expect("engine bytes");
        let cache: EngineIdentityCache = Arc::new(tokio::sync::Mutex::new(None));
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let first = tokio::spawn(cached_engine_identity(
            std::fs::File::open(&path).expect("first handle"),
            cache.clone(),
            move |held, identity| {
                entered.send(()).expect("signal actual worker entry");
                blocked
                    .recv_timeout(Duration::from_secs(5))
                    .expect("bounded worker release");
                hash_engine_file(held, identity)
            },
        ));
        tokio::time::timeout(Duration::from_secs(5), started)
            .await
            .expect("worker entry deadline")
            .expect("worker entered");
        first.abort();
        assert!(first.await.expect_err("requester cancelled").is_cancelled());
        assert!(
            cache.try_lock().is_err(),
            "worker must retain serialization after requester abort"
        );
        release.send(()).expect("release owned worker");
        let called_again = Arc::new(AtomicBool::new(false));
        let observed = called_again.clone();
        let (_, digest) = tokio::time::timeout(
            Duration::from_secs(5),
            cached_engine_identity(
                std::fs::File::open(&path).expect("next handle"),
                cache.clone(),
                move |held, identity| {
                    observed.store(true, Ordering::SeqCst);
                    hash_engine_file(held, identity)
                },
            ),
        )
        .await
        .expect("cache completion deadline")
        .expect("cache result");
        assert!(
            !called_again.load(Ordering::SeqCst),
            "cancelled requester cannot discard worker cache publication"
        );
        assert_eq!(
            digest,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn engine_identity_growing_reader_stops_after_one_extra_byte() {
        struct GrowingReader {
            consumed: Arc<std::sync::atomic::AtomicUsize>,
        }
        impl Read for GrowingReader {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                let count = self.consumed.fetch_add(bytes.len(), Ordering::SeqCst) + bytes.len();
                // Never return EOF; fail quickly if the production read budget
                // is removed, rather than hanging this regression forever.
                if count > 4 {
                    return Err(std::io::Error::other("reader exceeded regression budget"));
                }
                bytes.fill(0);
                Ok(bytes.len())
            }
        }
        let consumed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        assert_eq!(
            read_engine_digest(
                GrowingReader {
                    consumed: consumed.clone()
                },
                1
            ),
            Err("engine_changed".into())
        );
        assert_eq!(
            consumed.load(Ordering::SeqCst),
            2,
            "accepted length plus exactly one growth byte"
        );
    }

    #[test]
    fn engine_identity_rejects_mutation_before_hashing() {
        let directory = tempfile::tempdir().expect("owned test directory");
        let path = directory.path().join("engine");
        std::fs::write(&path, b"x").expect("initial bytes");
        let held = std::fs::File::open(&path).expect("held engine");
        let mut witness = held.try_clone().expect("shared cursor witness");
        let identity = engine_file_identity(&held).expect("initial identity");
        // Grow after the initial identity is accepted. The hash rejects the
        // changed identity before reading, rather than consuming the new tail.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("append")
            .write_all(&vec![0; 256 * 1024])
            .expect("grow");
        assert_eq!(
            hash_engine_file(held, identity),
            Err("engine_changed".into())
        );
        assert_eq!(witness.stream_position().expect("cursor"), 0);
    }

    #[tokio::test]
    async fn engine_identity_refuses_nonregular_empty_and_oversized_files_before_hashing() {
        let directory = tempfile::tempdir().expect("owned test directory");
        let cache: EngineIdentityCache = Arc::new(tokio::sync::Mutex::new(None));
        let path = directory.path().join("engine");
        let file = std::fs::File::create(&path).expect("sparse engine");
        for size in [0, MAX_ENGINE_IDENTITY_BYTES + 1] {
            file.set_len(size).expect("sparse logical length");
            assert!(cached_engine_identity(
                std::fs::File::open(&path).expect("held engine"),
                cache.clone(),
                |_, _| panic!("invalid engine must never start hashing")
            )
            .await
            .is_err());
        }
        assert!(cached_engine_identity(
            std::fs::File::open(directory.path()).expect("directory handle"),
            cache,
            |_, _| panic!("nonregular engine must never start hashing")
        )
        .await
        .is_err());
    }
}
