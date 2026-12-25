use super::*;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

use plurx_core::domain::Library;
use plurx_core::store::Store;

include!("startup_fixtures.rs");

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_startup_publishes_ffprobe_identity_after_discovery_finishes() {
    use std::time::Duration;

    let temp = crate::test_tempdir().expect("fixture directory");
    let executable = temp.path().join("ffprobe");
    crate::write_test_executable(
        &executable,
        "#!/bin/sh\nprintf 'ffprobe version fixture\n'\n",
        0o755,
    );
    let identity = crate::decode_facts::DecodeProbeIdentity::discover_fixture(
        executable.to_str().expect("fixture path"),
    )
    .await
    .expect("fixture identity");
    let digest = identity.build_digest().to_owned();
    let (finish, wait_for_finish) = tokio::sync::oneshot::channel();
    let binding = tokio::time::timeout(
        Duration::from_secs(5),
        start_decode_probe_discovery(async move {
            wait_for_finish.await.expect("allow discovery to finish");
            Ok(identity)
        }),
    )
    .await
    .expect("startup returned while discovery is pending");
    assert_eq!(binding.status().reason, Some("discovering"));

    finish.send(()).expect("discovery is still running");
    let identity = tokio::time::timeout(Duration::from_secs(5), binding.settled())
        .await
        .expect("late identity published");
    assert_eq!(identity.expect("bound identity").build_digest(), digest);
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn daemon_allocator_preserves_explicit_glibc_arena_settings() {
    use std::ffi::OsStr;

    assert!(has_glibc_arena_override(true, None));
    assert!(!has_glibc_arena_override(false, None));
    for settings in [
        "glibc.malloc.arena_max=8",
        "glibc.malloc.trim_threshold=4096:glibc.malloc.arena_test=2",
    ] {
        assert!(has_glibc_arena_override(false, Some(OsStr::new(settings))));
    }
    for settings in [
        "",
        "glibc.malloc.trim_threshold=4096",
        "unrelated.glibc.malloc.arena_max=8",
    ] {
        assert!(!has_glibc_arena_override(false, Some(OsStr::new(settings))));
    }
}

#[test]
fn owned_cluster_config_keeps_its_ports_bound_for_every_voter_start() {
    // A fixture that read a port and dropped its listener lost the port to
    // any socket bound in between, and its voter then failed with "Address
    // already in use". The owned config's ports stay taken as long as any
    // clone of the config lives, and every voter start is lent them.
    let root = crate::test_tempdir().expect("fixture root");
    let config = crate::owned_cluster_config(&root.path().join("database"));
    let clone = config.clone();
    drop(config);
    let (raft, api) = (clone.cluster.raft_bind, clone.cluster.api_bind);
    for address in [raft, api] {
        assert!(address.ip().is_loopback());
        assert_eq!(
            TcpListener::bind(address)
                .expect_err("no other socket can take an owned cluster port")
                .kind(),
            std::io::ErrorKind::AddrInUse
        );
    }
    let lent = clone
        .cluster
        .listeners
        .lend(raft, api)
        .expect("duplicate owned sockets")
        .expect("a voter start on the configured ports borrows the owned sockets");
    assert_eq!(lent.raft.local_addr().expect("lent Raft address"), raft);
    assert_eq!(lent.api.local_addr().expect("lent API address"), api);
}

#[tokio::test]
async fn media_runtime_record_uses_the_fragment_cache_engine_identity() {
    let record = media_runtime_identity().await;
    assert_eq!(
        record.engine_digest,
        crate::ffmpeg::fragment_index_engine_digest().await
    );
    assert_eq!(record.architecture, std::env::consts::ARCH);
    assert_eq!(record.engine_digest.len(), 64);
}

/// The operator-facing cluster refusal is a sentence, not a paragraph with
/// the indentation baked in.
///
/// It shipped reading `... active on              another cluster node`:
/// two continuation lines inside the literal had lost their trailing `\`,
/// so fourteen columns of Rust source indentation became fourteen spaces
/// in the message. Nothing asserted on it, so `cargo fmt` kept it aligned
/// and every test stayed green. A run of two spaces is the whole tell.
#[test]
fn the_cluster_refusals_read_as_sentences() {
    assert!(
        !ARTWORK_PASS_UNAVAILABLE.contains("  "),
        "source indentation leaked into an operator message: \
             {ARTWORK_PASS_UNAVAILABLE:?}"
    );
    // And it is still the whole sentence, so the assertion above cannot be
    // satisfied by shortening the message instead of fixing it.
    assert!(ARTWORK_PASS_UNAVAILABLE.starts_with("the artwork provider pass is not available"));
    assert!(ARTWORK_PASS_UNAVAILABLE.ends_with("never runs cluster-wide provider work"));
    assert!(ARTWORK_PASS_UNAVAILABLE.contains("admitted as a learner"));
}

/// The scratch directory is cleared at boot because a half-written segment
/// from a killed process is worse than no segment. The two caches are its
/// siblings precisely so that clearing does not reach them: a cache that
/// empties on restart is a warm-up cost with none of the benefit.
#[test]
fn boot_clears_the_session_scratch_and_nothing_else() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let data = tmp.path();

    let first = create_dirs(data).expect("first boot");
    std::fs::write(first.transcode.join("stale-session.m4s"), b"half").expect("write");
    std::fs::write(first.cache.join("finished.mp4"), b"kept").expect("write");
    std::fs::write(first.subs.join("extracted.srt"), b"kept").expect("write");
    std::fs::write(first.artwork.join("poster.jpg"), b"kept").expect("write");
    std::fs::write(first.runtime_cache.join("ffmpeg.capabilities"), b"kept").expect("write");
    std::fs::write(first.renditions.join("admitted.json"), b"kept").expect("write");

    let second = create_dirs(data).expect("second boot");
    assert_eq!(second.transcode, first.transcode);
    assert!(
        !second.transcode.join("stale-session.m4s").exists(),
        "a stale session must not survive a restart"
    );
    assert!(second.transcode.is_dir(), "and the directory is recreated");
    for kept in [
        second.cache.join("finished.mp4"),
        second.subs.join("extracted.srt"),
        second.artwork.join("poster.jpg"),
        second.runtime_cache.join("ffmpeg.capabilities"),
        second.renditions.join("admitted.json"),
    ] {
        assert!(kept.exists(), "{} must survive a restart", kept.display());
    }
    // The caches are siblings of the scratch, not children of it: nested,
    // the boot clear above would take them with it.
    assert!(!second.cache.starts_with(&second.transcode));
    assert!(!second.subs.starts_with(&second.transcode));
}

#[test]
fn split_storage_roots_preserve_cache_and_clear_only_scratch() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let storage = StorageConfig {
        data_dir: tmp.path().join("durable"),
        cache_dir: tmp.path().join("persistent"),
        transcode_dir: tmp.path().join("scratch"),
        ..Default::default()
    };
    std::fs::create_dir_all(&storage.data_dir).expect("durable root");
    let first = create_dirs_for_storage(&storage).expect("first split boot");
    std::fs::write(storage.data_dir.join("authority.marker"), b"durable").expect("authority");
    std::fs::write(first.cache.join("finished.mp4"), b"kept").expect("cache");
    let offline_generation = first.cache.join("offline/ready/media");
    std::fs::create_dir_all(&offline_generation).expect("offline generation");
    std::fs::write(offline_generation.join("segment-00001.m4s"), b"kept").expect("offline segment");
    std::fs::write(first.subs.join("extracted.srt"), b"kept").expect("subs");
    std::fs::write(first.artwork.join("poster.jpg"), b"kept").expect("artwork");
    std::fs::write(first.runtime_cache.join("ffmpeg.capabilities"), b"kept")
        .expect("runtime cache");
    std::fs::write(first.renditions.join("admitted.json"), b"kept").expect("VOD rendition");
    std::fs::write(first.transcode.join("partial.m4s"), b"discard").expect("scratch");

    let second = create_dirs_for_storage(&storage).expect("second split boot");
    let cache_root = std::fs::canonicalize(&storage.cache_dir).expect("cache identity");
    let scratch_root = std::fs::canonicalize(&storage.transcode_dir).expect("scratch identity");
    assert_eq!(second.artwork, cache_root.join("artwork"));
    assert_eq!(second.cache, cache_root.join("transcode"));
    assert_eq!(second.subs, cache_root.join("subs"));
    assert_eq!(second.runtime_cache, cache_root.join("runtime"));
    assert_eq!(second.renditions, cache_root.join("renditions"));
    assert_eq!(second.transcode, scratch_root);
    assert!(storage.data_dir.join("authority.marker").exists());
    assert!(second.cache.join("finished.mp4").exists());
    assert!(
        second
            .cache
            .join("offline/ready/media/segment-00001.m4s")
            .exists(),
        "nested offline-generation bytes must survive restart"
    );
    assert!(second.subs.join("extracted.srt").exists());
    assert!(second.artwork.join("poster.jpg").exists());
    assert!(second.runtime_cache.join("ffmpeg.capabilities").exists());
    assert!(second.renditions.join("admitted.json").exists());
    assert!(!second.transcode.join("partial.m4s").exists());
    assert!(
        second.transcode.join(TRANSCODE_SCRATCH_MARKER).exists(),
        "the exact scratch ownership marker must survive cleanup"
    );
}

#[test]
fn scratch_must_not_contain_authoritative_or_persistent_roots() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let mut config = Config::default();
    config.storage.data_dir = tmp.path().join("scratch").join("durable");
    config.storage.cache_dir = tmp.path().join("scratch").join("persistent");
    config.storage.transcode_dir = tmp.path().join("scratch");
    let error = format!(
        "{:#}",
        canonicalize_storage_roots(&mut config).expect_err("scratch ancestor must fail")
    );
    assert!(
        error.contains("contains authoritative data root"),
        "{error}"
    );
}

#[test]
fn shared_cache_root_is_never_scratch_or_a_local_cache_alias() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let scratch = tmp.path().join("scratch");
    let shared = scratch.join("shared-cache");
    std::fs::create_dir_all(shared.join("objects")).expect("shared cache root");
    let shared_object = shared.join("objects/immutable-segment");
    std::fs::write(&shared_object, b"must survive").expect("shared cache object");

    let mut nested = Config::default();
    nested.storage.data_dir = tmp.path().join("nested-durable");
    nested.storage.cache_dir = tmp.path().join("nested-local-cache");
    nested.storage.transcode_dir = scratch;
    nested.cluster.shared_cache_dir = shared;
    nested.cluster.shared_cache_id = "shared-a".to_string();
    let error = format!(
        "{:#}",
        canonicalize_storage_roots(&mut nested)
            .expect_err("scratch containing shared cache must fail")
    );
    assert!(
        error.contains("verified shared cache root") && error.contains("scratch"),
        "{error}"
    );
    assert_eq!(
        std::fs::read(&shared_object).expect("shared object survives"),
        b"must survive"
    );
    assert!(!nested
        .storage
        .transcode_dir
        .join(TRANSCODE_SCRATCH_MARKER)
        .exists());

    let local_cache = tmp.path().join("aliased-local-cache");
    std::fs::create_dir_all(&local_cache).expect("local cache root");
    let mut aliased = Config::default();
    aliased.storage.data_dir = tmp.path().join("aliased-durable");
    aliased.storage.cache_dir = local_cache.clone();
    aliased.storage.transcode_dir = tmp.path().join("aliased-scratch");
    aliased.cluster.shared_cache_dir = local_cache;
    aliased.cluster.shared_cache_id = "shared-a".to_string();
    let error = format!(
        "{:#}",
        canonicalize_storage_roots(&mut aliased)
            .expect_err("shared and local cache roots must be disjoint")
    );
    assert!(
        error.contains("aliases another authoritative or persistent storage root"),
        "{error}"
    );
}

#[test]
fn missing_shared_cache_mount_preserves_node_local_fallback() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let missing_shared = tmp.path().join("offline-shared-mount");
    let mut config = Config::default();
    config.storage.data_dir = tmp.path().join("durable");
    config.storage.cache_dir = tmp.path().join("local-cache");
    config.storage.transcode_dir = tmp.path().join("scratch");
    config.cluster.shared_cache_dir = missing_shared.clone();
    config.cluster.shared_cache_id = "shared-a".to_string();

    canonicalize_storage_roots(&mut config)
        .expect("an unavailable shared cache retains node-local fallback");
    assert_eq!(config.cluster.shared_cache_dir, missing_shared);
    assert!(
        !config.cluster.shared_cache_dir.exists(),
        "P5 preflight must not create an unavailable shared mount"
    );
}

#[test]
fn populated_unowned_explicit_scratch_is_refused_and_untouched() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let scratch = tmp.path().join("broad-existing-directory");
    std::fs::create_dir_all(&scratch).expect("scratch root");
    let unrelated = scratch.join("unrelated-host-data");
    std::fs::write(&unrelated, b"must survive").expect("unrelated data");

    let mut config = Config::default();
    config.storage.data_dir = tmp.path().join("durable");
    config.storage.cache_dir = tmp.path().join("persistent");
    config.storage.transcode_dir = scratch;
    let error = format!(
        "{:#}",
        create_dirs_for_storage(&config.storage).expect_err("unowned scratch must fail")
    );
    assert!(
        error.contains("populated before ownership could be claimed"),
        "{error}"
    );
    assert_eq!(
        std::fs::read(&unrelated).expect("unrelated data remains"),
        b"must survive"
    );
}

#[test]
fn prelock_storage_validation_never_clears_owned_live_scratch() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let storage = StorageConfig {
        data_dir: tmp.path().join("durable"),
        cache_dir: tmp.path().join("persistent"),
        transcode_dir: tmp.path().join("scratch"),
        ..Default::default()
    };
    let first = create_dirs_for_storage(&storage).expect("first daemon owns scratch");
    let live = first.transcode.join("live-session/segment-00001.m4s");
    std::fs::create_dir_all(live.parent().expect("live parent")).expect("live session");
    std::fs::write(&live, b"currently-serving").expect("live segment");

    let mut second = Config {
        storage,
        ..Default::default()
    };
    canonicalize_storage_roots(&mut second).expect("second daemon prelock validation");
    assert_eq!(
        std::fs::read(&live).expect("live segment remains"),
        b"currently-serving",
        "prelock startup work must not clear the active daemon's scratch"
    );
}

#[test]
fn scratch_must_not_be_nested_inside_a_managed_cache() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let mut config = Config::default();
    config.storage.data_dir = tmp.path().join("durable");
    config.storage.cache_dir = tmp.path().join("persistent");
    config.storage.transcode_dir = config
        .storage
        .cache_dir
        .join("transcode")
        .join("live-sessions");
    let error = format!(
        "{:#}",
        canonicalize_storage_roots(&mut config).expect_err("nested scratch must fail")
    );
    assert!(error.contains("is inside persistent cache path"), "{error}");
}

#[test]
fn authoritative_data_must_not_be_a_managed_cache_child() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let mut config = Config::default();
    config.storage.cache_dir = tmp.path().join("persistent");
    config.storage.data_dir = config.storage.cache_dir.join("transcode");
    let error = format!(
        "{:#}",
        canonicalize_storage_roots(&mut config)
            .expect_err("authority/cache identity collision must fail")
    );
    assert!(
        error.contains("authoritative data root") && error.contains("managed persistent cache"),
        "{error}"
    );
}

#[cfg(unix)]
#[test]
fn metadata_refresh_resolves_the_daemon_storage_topology() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let cache = tmp.path().join("persistent");
    let artwork_target = tmp.path().join("artwork-on-another-disk");
    std::fs::create_dir_all(&cache).expect("cache root");
    std::fs::create_dir_all(&artwork_target).expect("artwork target");
    std::os::unix::fs::symlink(&artwork_target, cache.join("artwork"))
        .expect("supported artwork relocation");

    let mut config = Config::default();
    config.storage.data_dir = tmp.path().join("durable");
    config.storage.cache_dir = cache;
    config.storage.transcode_dir = tmp.path().join("scratch");
    let refresh_dirs = canonicalize_storage_roots(&mut config).expect("refresh topology preflight");
    let (daemon_dirs, _) =
        prepare_storage_dirs(&config.storage, false, &[], &[]).expect("daemon topology preflight");

    assert_eq!(refresh_dirs.artwork, daemon_dirs.artwork);
    assert_eq!(refresh_dirs.cache, daemon_dirs.cache);
    assert_eq!(refresh_dirs.subs, daemon_dirs.subs);
    assert_eq!(refresh_dirs.transcode, daemon_dirs.transcode);
    assert_eq!(
        refresh_dirs.artwork,
        std::fs::canonicalize(&artwork_target).expect("canonical artwork target")
    );
}

#[cfg(unix)]
#[test]
fn a_legacy_transcode_cache_symlink_does_not_relocate_its_siblings() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let data = tmp.path().join("durable");
    let cache_root = data.join("cache");
    let transcode_target = tmp.path().join("transcodes-on-another-disk");
    std::fs::create_dir_all(&cache_root).expect("legacy cache root");
    std::fs::create_dir_all(&transcode_target).expect("transcode target");
    std::os::unix::fs::symlink(&transcode_target, cache_root.join("transcode"))
        .expect("legacy transcode relocation");

    let dirs = create_dirs(&data).expect("legacy layout boot");
    assert_eq!(
        dirs.cache,
        std::fs::canonicalize(&transcode_target).expect("canonical transcode target")
    );
    for (actual, expected) in [
        (&dirs.subs, cache_root.join("subs")),
        (&dirs.runtime_cache, cache_root.join("runtime")),
        (&dirs.renditions, cache_root.join("renditions")),
    ] {
        assert_eq!(
            actual,
            &std::fs::canonicalize(&expected).expect("canonical legacy sibling"),
            "resolving the transcode leaf must not move {}",
            expected.display()
        );
    }
}

#[test]
fn credential_key_inside_scratch_is_refused_without_deleting_it() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let scratch = tmp.path().join("scratch");
    std::fs::create_dir_all(&scratch).expect("scratch root");
    let key = scratch.join("credentials.key");
    std::fs::write(&key, b"authoritative-key-material").expect("credential key");
    let mut config = Config::default();
    config.storage.data_dir = tmp.path().join("durable");
    config.storage.cache_dir = tmp.path().join("persistent");
    config.storage.transcode_dir = scratch;
    config.cluster.credential_key_file = key.clone();

    let error = format!(
        "{:#}",
        canonicalize_storage_roots(&mut config).expect_err("credential key in scratch must fail")
    );
    assert!(
        error.contains("credential key") && error.contains("transcode scratch"),
        "{error}"
    );
    assert_eq!(
        std::fs::read(&key).expect("credential key survives"),
        b"authoritative-key-material"
    );
}

#[cfg(unix)]
#[test]
fn selected_credential_key_inode_is_protected_during_startup_scratch_cleanup() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let data = tmp.path().join("durable");
    let cache = tmp.path().join("persistent");
    let scratch = tmp.path().join("scratch");
    let storage = StorageConfig {
        data_dir: data.clone(),
        cache_dir: cache,
        transcode_dir: scratch,
        ..Default::default()
    };
    let initial = create_dirs_for_storage(&storage).expect("claim explicit scratch");
    let key = data.join("credentials.key");
    std::fs::write(&key, b"authoritative-key-material").expect("credential key");
    let alias = initial.transcode.join("credential-key-alias");
    std::fs::hard_link(&key, &alias).expect("same-inode scratch alias");

    let mut config = Config {
        storage,
        ..Default::default()
    };
    config.cluster.credential_key_file = key.clone();
    let error = format!(
        "{:#}",
        create_dirs_for_config(&config)
            .expect_err("the selected key identity must reach scratch cleanup")
    );
    assert!(error.contains("protected storage identity"), "{error}");
    assert_eq!(
        std::fs::read(&key).expect("credential key survives"),
        b"authoritative-key-material"
    );
    assert_eq!(
        std::fs::read(&alias).expect("scratch alias survives"),
        b"authoritative-key-material"
    );
}

#[cfg(unix)]
#[test]
fn filesystem_identity_alias_is_refused_even_without_ancestry() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let target = tmp.path().join("one-mounted-directory");
    let scratch_name = tmp.path().join("scratch-name");
    let cache_name = tmp.path().join("cache-name");
    std::fs::create_dir(&target).expect("target directory");
    std::os::unix::fs::symlink(&target, &scratch_name).expect("scratch alias");
    std::os::unix::fs::symlink(&target, &cache_name).expect("cache alias");
    let scratch = std::fs::canonicalize(&scratch_name).expect("scratch identity path");
    let cache = std::fs::canonicalize(&cache_name).expect("cache identity path");

    let error = format!(
        "{:#}",
        ensure_distinct_storage_identities(&scratch, &[("persistent cache", &cache)], false,)
            .expect_err("one inode under two names must fail")
    );
    assert!(error.contains("aliases persistent cache"), "{error}");
}

#[cfg(unix)]
#[test]
fn persistent_symlink_alias_to_scratch_is_refused_without_cleanup() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let cache = tmp.path().join("persistent");
    let scratch = tmp.path().join("scratch");
    std::fs::create_dir_all(&cache).expect("cache root");
    std::fs::create_dir_all(&scratch).expect("scratch root");
    let persistent = scratch.join("offline-package.bin");
    std::fs::write(&persistent, b"must survive").expect("persistent bytes");
    std::os::unix::fs::symlink(&scratch, cache.join("transcode")).expect("cache/scratch alias");

    let mut config = Config::default();
    config.storage.data_dir = tmp.path().join("durable");
    config.storage.cache_dir = cache;
    config.storage.transcode_dir = scratch;
    let error = format!(
        "{:#}",
        canonicalize_storage_roots(&mut config).expect_err("alias must fail")
    );
    assert!(error.contains("contains persistent cache path"), "{error}");
    assert_eq!(
        std::fs::read(&persistent).expect("persistent alias target survives"),
        b"must survive"
    );
    assert!(!config
        .storage
        .transcode_dir
        .join(TRANSCODE_SCRATCH_MARKER)
        .exists());
}

#[cfg(unix)]
#[test]
fn vod_cache_children_cannot_alias_scratch_without_being_validated() {
    for child in ["runtime", "renditions"] {
        let tmp = crate::test_tempdir().expect("tempdir");
        let cache = tmp.path().join("persistent");
        let scratch = tmp.path().join("scratch");
        std::fs::create_dir_all(&cache).expect("cache root");
        std::fs::create_dir_all(&scratch).expect("scratch root");
        let bytes = scratch.join("must-survive.bin");
        std::fs::write(&bytes, b"must survive").expect("target bytes");
        std::os::unix::fs::symlink(&scratch, cache.join(child)).expect("cache/scratch alias");

        let mut config = Config::default();
        config.storage.data_dir = tmp.path().join("durable");
        config.storage.cache_dir = cache;
        config.storage.transcode_dir = scratch;
        let error = format!(
            "{:#}",
            canonicalize_storage_roots(&mut config)
                .expect_err("every derived cache child must be checked")
        );
        assert!(
            error.contains("transcode scratch") && error.contains("persistent cache path"),
            "{child}: {error}"
        );
        assert_eq!(
            std::fs::read(&bytes).expect("aliased bytes survive"),
            b"must survive"
        );
        assert!(!config
            .storage
            .transcode_dir
            .join(TRANSCODE_SCRATCH_MARKER)
            .exists());
    }
}

#[cfg(unix)]
#[test]
fn legacy_scratch_symlink_is_refused_without_touching_its_target() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let data = tmp.path().join("durable");
    let external = tmp.path().join("external-host-tree");
    std::fs::create_dir_all(&data).expect("data root");
    std::fs::create_dir_all(&external).expect("external target");
    let unrelated = external.join("unrelated-host-data");
    std::fs::write(&unrelated, b"must survive").expect("unrelated data");
    std::os::unix::fs::symlink(&external, data.join("transcode")).expect("legacy scratch symlink");

    let error = format!(
        "{:#}",
        create_dirs(&data).expect_err("legacy scratch symlink must fail")
    );
    // Assert on the guard's own words, not on the surrounding context
    // string: "legacy transcode scratch" is in the `with_context` of every
    // path through here, so it stays green with the guard deleted.
    assert!(error.contains("is a symlink"), "{error}");
    assert!(
        error.contains("configure an explicit empty scratch root"),
        "{error}"
    );
    assert_eq!(
        std::fs::read(&unrelated).expect("external target survives"),
        b"must survive"
    );
}

/// A failed scratch clear must fail startup and leave the bytes it could
/// not remove observable.
///
/// The injection is deliberately not a permission change: `chmod 0500` is
/// ignored by uid 0, so as root the clear succeeded, this test failed, and
/// the bytes it claims to preserve were in fact deleted. The failure is
/// injected through plurx-core's test-only scratch failpoint instead, which
/// behaves identically for root and for an unprivileged uid.
#[cfg(unix)]
#[test]
fn incomplete_scratch_cleanup_fails_startup_and_preserves_the_error_target() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let storage = StorageConfig {
        data_dir: tmp.path().join("durable"),
        cache_dir: tmp.path().join("persistent"),
        transcode_dir: tmp.path().join("scratch"),
        ..Default::default()
    };
    let first = create_dirs_for_storage(&storage).expect("claim scratch");
    let stale = first.transcode.join("stale-session.m4s");
    std::fs::write(&stale, b"partial").expect("stale segment");

    plurx_core::fs_secure::scratch_fault::arm_cleanup_failure();
    let result = create_dirs_for_storage(&storage);
    plurx_core::fs_secure::scratch_fault::disarm();

    let error = format!(
        "{:#}",
        result.expect_err("partial cleanup must fail startup")
    );
    assert!(
        error.contains("securely clearing transcode scratch"),
        "{error}"
    );
    assert!(
        stale.exists(),
        "the failed cleanup target must remain observable"
    );

    // And with nothing injected the same boot clears it, so the assertion
    // above is about the failure and not about a clear that never runs.
    let second = create_dirs_for_storage(&storage).expect("uninjected boot clears scratch");
    assert!(!second.transcode.join("stale-session.m4s").exists());
}

/// The same property for the legacy `<data_dir>/transcode` root, which
/// carries no ownership marker and takes a different cleanup call.
#[cfg(unix)]
#[test]
fn incomplete_legacy_scratch_cleanup_fails_startup_and_preserves_its_target() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let data = tmp.path().join("durable");
    let first = create_dirs(&data).expect("first boot");
    let stale = first.transcode.join("stale-session.m4s");
    std::fs::write(&stale, b"partial").expect("stale segment");

    plurx_core::fs_secure::scratch_fault::arm_cleanup_failure();
    let result = create_dirs(&data);
    plurx_core::fs_secure::scratch_fault::disarm();

    let error = format!(
        "{:#}",
        result.expect_err("a failed legacy clear must fail startup")
    );
    assert!(
        error.contains("securely clearing legacy transcode scratch"),
        "{error}"
    );
    assert!(
        stale.exists(),
        "the failed cleanup target must remain observable"
    );
}

#[test]
fn cache_or_scratch_device_failure_leaves_authoritative_bytes_untouched() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let data = tmp.path().join("durable");
    std::fs::create_dir_all(&data).expect("durable root");
    let marker = data.join("authority.marker");
    std::fs::write(&marker, b"do-not-move").expect("authority marker");

    let blocked_cache = tmp.path().join("blocked-cache");
    std::fs::write(&blocked_cache, b"not a directory").expect("blocked cache");
    let cache_error = create_dirs_for_storage(&StorageConfig {
        data_dir: data.clone(),
        cache_dir: blocked_cache,
        ..Default::default()
    })
    .expect_err("cache device failure");
    assert!(cache_error.to_string().contains("persistent cache"));
    assert_eq!(
        std::fs::read(&marker).expect("authority survives cache failure"),
        b"do-not-move"
    );

    let blocked_scratch = tmp.path().join("blocked-scratch");
    std::fs::write(&blocked_scratch, b"not a directory").expect("blocked scratch");
    let scratch_error = create_dirs_for_storage(&StorageConfig {
        data_dir: data,
        transcode_dir: blocked_scratch,
        ..Default::default()
    })
    .expect_err("scratch device failure");
    assert!(scratch_error.to_string().contains("transcode"));
    assert_eq!(
        std::fs::read(&marker).expect("authority survives scratch failure"),
        b"do-not-move"
    );
}

/// The ENOTDIR test above simulates a dead device with a regular file
/// where a directory belongs, which is a different error class from a full
/// one. This is the real thing: a filesystem that returns `ENOSPC` for
/// every new inode, which is what a full cache or scratch device does.
///
/// Mounting a tmpfs needs privilege, so an unprivileged run says so and
/// skips rather than passing silently.
#[cfg(target_os = "linux")]
#[test]
fn a_full_cache_or_scratch_device_never_relocates_authoritative_bytes() {
    if std::env::var_os("PLURX_RUN_STORAGE_PRESSURE_TEST").is_none() {
        return;
    }
    assert_eq!(
        unsafe { libc::geteuid() },
        0,
        "the opt-in ENOSPC storage-pressure test must run as root"
    );
    struct Mounted(PathBuf);
    impl Drop for Mounted {
        fn drop(&mut self) {
            let _ = std::process::Command::new("umount").arg(&self.0).status();
        }
    }

    let tmp = crate::test_tempdir().expect("tempdir");
    let full = tmp.path().join("full-device");
    std::fs::create_dir(&full).expect("mount point");
    let status = std::process::Command::new("mount")
        .args(["-t", "tmpfs", "-o", "size=64k,nr_inodes=8", "tmpfs"])
        .arg(&full)
        .status()
        .expect("run mount");
    assert!(
        status.success(),
        "opt-in ENOSPC tmpfs setup failed: {status}"
    );
    let _mounted = Mounted(full.clone());
    // Exhaust the filesystem so every later create returns ENOSPC,
    // whatever this kernel charges a directory.
    let mut exhausted = false;
    for index in 0..4_096 {
        if let Err(error) = std::fs::create_dir(full.join(format!("filler-{index}"))) {
            assert_eq!(
                error.raw_os_error(),
                Some(libc::ENOSPC),
                "the filler must stop on a full device, not on {error}"
            );
            exhausted = true;
            break;
        }
    }
    assert!(exhausted, "the tmpfs never filled up");

    let data = tmp.path().join("durable");
    std::fs::create_dir_all(&data).expect("durable root");
    let marker = data.join("authority.marker");
    std::fs::write(&marker, b"do-not-move").expect("authority marker");

    let cache_error = format!(
        "{:#}",
        create_dirs_for_storage(&StorageConfig {
            data_dir: data.clone(),
            cache_dir: full.join("cache"),
            ..Default::default()
        })
        .expect_err("a full cache device must fail startup")
    );
    assert!(cache_error.contains("persistent cache"), "{cache_error}");
    assert!(
        cache_error.contains("No space left on device"),
        "the operator must see why: {cache_error}"
    );

    let scratch_error = format!(
        "{:#}",
        create_dirs_for_storage(&StorageConfig {
            data_dir: data.clone(),
            transcode_dir: full.join("scratch"),
            ..Default::default()
        })
        .expect_err("a full scratch device must fail startup")
    );
    assert!(scratch_error.contains("transcode"), "{scratch_error}");
    assert!(
        scratch_error.contains("No space left on device"),
        "{scratch_error}"
    );

    assert_eq!(
        std::fs::read(&marker).expect("authority survives a full device"),
        b"do-not-move"
    );
    assert!(
        !data.join("plurx.db").exists(),
        "a failed cache or scratch layout must not create a database"
    );
    for entry in std::fs::read_dir(&full).expect("read the full device") {
        let entry = entry.expect("full device entry");
        assert!(
            entry.file_name().to_string_lossy().starts_with("filler-"),
            "nothing may be placed on the full device: {:?}",
            entry.path()
        );
    }
}

/// `storage.cache_dir` switches the node-local caches wholesale and
/// migrates nothing. Completed offline packages live under the old root,
/// so silence there is bytes the operator cannot find and cannot reclaim.
#[test]
fn setting_cache_dir_warns_about_the_legacy_cache_it_strands() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let data = tmp.path().join("durable");
    let legacy = create_dirs(&data).expect("legacy boot");
    std::fs::write(legacy.artwork.join("poster.jpg"), b"kept").expect("legacy artwork");
    let offline = legacy.cache.join("offline/ready/media");
    std::fs::create_dir_all(&offline).expect("offline generation");
    std::fs::write(offline.join("segment-00001.m4s"), b"kept").expect("offline segment");
    std::fs::write(
        legacy.runtime_cache.join("ffmpeg.capabilities"),
        b"regenerable",
    )
    .expect("legacy runtime cache");
    let rendition = legacy.renditions.join("title-1/manifest.json");
    std::fs::create_dir_all(rendition.parent().expect("rendition parent"))
        .expect("legacy rendition");
    std::fs::write(&rendition, b"admitted").expect("legacy rendition manifest");

    let storage = StorageConfig {
        data_dir: data.clone(),
        cache_dir: tmp.path().join("persistent"),
        ..Default::default()
    };
    let logs = captured(|| {
        create_dirs_for_storage(&storage).expect("split boot");
    });

    let warned = logs.tail("warn", 16);
    assert_eq!(warned.len(), 1, "{warned:?}");
    let message = format!("{warned:?}");
    assert!(message.contains("still holds entries"), "{message}");
    assert!(message.contains("offline"), "{message}");
    assert!(message.contains("admitted VOD renditions"), "{message}");
    assert!(message.contains("ffmpeg runtime cache"), "{message}");
    assert!(message.contains("delete or regenerate"), "{message}");
    assert!(
        message.contains(&data.display().to_string()),
        "both roots must be named: {message}"
    );
    assert!(
        message.contains(&tmp.path().join("persistent").display().to_string()),
        "both roots must be named: {message}"
    );
    // The legacy bytes are reported, never removed.
    assert!(legacy.artwork.join("poster.jpg").exists());
    assert!(offline.join("segment-00001.m4s").exists());
    assert!(legacy.runtime_cache.join("ffmpeg.capabilities").exists());
    assert!(rendition.exists());
}

/// The warning is about strandedness, not about `cache_dir` being set: an
/// empty legacy cache has nothing to report.
#[test]
fn an_empty_legacy_cache_produces_no_warning() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let storage = StorageConfig {
        data_dir: tmp.path().join("durable"),
        cache_dir: tmp.path().join("persistent"),
        ..Default::default()
    };
    std::fs::create_dir_all(&storage.data_dir).expect("durable root");
    let logs = captured(|| {
        create_dirs_for_storage(&storage).expect("split boot");
    });
    // Scoped to this warning rather than to "no warnings at all": under a
    // umask that makes the scratch root group-writable the boot also warns
    // about repairing it, which is a different and correct report.
    let warned = logs.tail("warn", 16);
    assert!(
        !format!("{warned:?}").contains("still holds entries"),
        "{warned:?}"
    );
}

#[test]
fn a_data_dir_that_cannot_be_created_is_reported_with_its_path() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let blocked = tmp.path().join("data");
    std::fs::write(&blocked, b"a file, not a directory").expect("write");
    let error = format!("{:#}", create_dirs(&blocked).expect_err("must fail"));
    assert!(error.contains("configured data"), "{error}");
}

/// An empty `PLURX_HWACCEL=` is what Compose produces for an unset
/// variable. Seeding the stored setting from it would overwrite the
/// operator's chosen encoder with "no preference" at every restart.
#[test]
fn an_empty_hwaccel_override_does_not_overwrite_the_stored_preference() {
    assert_eq!(hwaccel_override(None), None);
    assert_eq!(hwaccel_override(Some(String::new())), None);
    assert_eq!(
        hwaccel_override(Some("  NVENC  ".to_owned())),
        Some("nvenc".to_owned())
    );
}

/// "auto" is the *absence* of a preference. Passed to the chooser
/// literally it matches no encoder, so a node with a working GPU would
/// quietly fall back to software.
#[test]
fn auto_is_asked_as_no_preference_at_all() {
    assert_eq!(probe_preference("auto"), "");
    assert_eq!(probe_preference("nvenc"), "nvenc");
    assert_eq!(probe_preference(""), "");
}

/// Both the boot probe and the admin UI read the stored setting, so there
/// is one answer rather than two that can disagree.
#[tokio::test]
async fn the_stored_encoder_preference_defaults_to_auto_and_is_read_back() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let store = store_in(tmp.path());

    assert_eq!(resolve_hwaccel_pref(&store).await.expect("pref"), "auto");

    // PLURX_HWACCEL seeds the stored setting, so the admin UI shows what
    // the deployment asked for rather than disagreeing with it. Set and
    // cleared here because the variable is process-wide.
    std::env::set_var("PLURX_HWACCEL", "  NVENC  ");
    assert_eq!(resolve_hwaccel_pref(&store).await.expect("pref"), "nvenc");
    assert_eq!(
        store.get_setting(keys::HWACCEL).await.expect("setting"),
        Some("nvenc".to_owned()),
        "the env override must be durable, not just this boot's answer"
    );
    std::env::remove_var("PLURX_HWACCEL");

    store
        .put_setting(keys::HWACCEL, "vaapi")
        .await
        .expect("put");
    assert_eq!(resolve_hwaccel_pref(&store).await.expect("pref"), "vaapi");

    // A setting cleared through the UI is "no preference", not the empty
    // encoder name — which would select nothing at all.
    store.put_setting(keys::HWACCEL, "").await.expect("put");
    assert_eq!(resolve_hwaccel_pref(&store).await.expect("pref"), "auto");
}

/// The settings page renders this verbatim, so nothing at all must not
/// arrive as a blank version string.
#[test]
fn a_silent_binary_reports_no_version_rather_than_an_empty_one() {
    assert_eq!(
        first_version_line(b"ffmpeg version 7.1.1 Copyright (c)\nbuilt with clang\n"),
        Some("ffmpeg version 7.1.1 Copyright (c)".to_owned())
    );
    assert_eq!(first_version_line(b""), None);
    assert_eq!(first_version_line(b"   \nffmpeg version 7\n"), None);
}

/// A binary that is not there is not a startup failure — the settings page
/// simply has no version to show.
#[tokio::test]
async fn a_missing_ffmpeg_has_no_version() {
    assert_eq!(ffmpeg_version("plurxd-no-such-binary-anywhere").await, None);
}

/// And a binary that does answer is reported by its own first line. Run
/// against `/bin/echo` rather than ffmpeg so the spawn is real but the
/// output is this test's to choose: what is being pinned is that the
/// banner reaching the settings page is the process's actual stdout,
/// which a version read from anywhere else would not be.
#[tokio::test]
async fn a_version_banner_is_read_from_what_the_binary_printed() {
    assert_eq!(
        ffmpeg_version("/bin/echo").await,
        Some("-version".to_owned()),
        "echo repeats the flag it was passed, so that is the banner"
    );
}

/// The container health check. Its output lands in `docker inspect`, and
/// its verdict decides whether an orchestrator restarts the server — so a
/// server answering anything but 200 has to fail rather than pass quietly.
#[test]
fn the_health_check_believes_only_a_200() {
    fn serve_once(
        status_line: &'static str,
    ) -> (
        u16,
        std::sync::mpsc::Receiver<Vec<u8>>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (request_tx, request_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            if let Ok((mut socket, _)) = listener.accept() {
                let mut request = [0u8; 512];
                let read = socket.read(&mut request).unwrap_or_default();
                let _ = request_tx.send(request[..read].to_vec());
                let _ = socket.write_all(status_line.as_bytes());
            }
        });
        (port, request_rx, handle)
    }

    let tmp = crate::test_tempdir().expect("tempdir");
    let mut config = config_in(tmp.path());

    let (port, request, server) = serve_once("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
    config.server.bind = format!("127.0.0.1:{port}").parse().expect("addr");
    healthcheck(&config).expect("a 200 is healthy");
    assert!(
        request
            .recv()
            .expect("health request")
            .starts_with(b"GET /readyz HTTP/1.0\r\n"),
        "container health must measure serving readiness"
    );
    server.join().expect("server thread");

    let (port, _request, server) = serve_once("HTTP/1.1 503 Service Unavailable\r\n\r\n");
    config.server.bind = format!("127.0.0.1:{port}").parse().expect("addr");
    let error = format!(
        "{:#}",
        healthcheck(&config).expect_err("503 is not healthy")
    );
    assert!(error.contains("503"), "{error}");
    server.join().expect("server thread");

    // Nothing listening at all is unhealthy, and says which address it
    // could not reach.
    config.server.bind = "127.0.0.1:1".parse().expect("addr");
    let error = format!("{:#}", healthcheck(&config).expect_err("no server"));
    assert!(error.contains("127.0.0.1:1"), "{error}");
}

/// `plurxd healthcheck` is what Docker runs, so it has to reach the
/// running server through the same config the server was started with.
#[tokio::test]
async fn the_healthcheck_subcommand_probes_the_configured_port() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server = std::thread::spawn(move || {
        if let Ok((mut socket, _)) = listener.accept() {
            let mut request = [0u8; 512];
            let _ = socket.read(&mut request);
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        }
    });

    let tmp = crate::test_tempdir().expect("tempdir");
    let mut config = config_in(tmp.path());
    config.server.bind = format!("127.0.0.1:{port}").parse().expect("addr");
    dispatch(Command::Healthcheck, config, None)
        .await
        .expect("healthy");
    server.join().expect("server thread");
}

/// A console process is not a daemon-local revocation authority. The
/// refusal must happen before either the password or existing sessions can
/// change, even when the target store is otherwise writable.
#[tokio::test]
async fn console_password_reset_fails_closed_before_any_store_mutation() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let config = config_in(tmp.path());
    let store = store_in(tmp.path());
    let hash = plurx_core::auth::hash_password("original-password").expect("hash");
    let user = store
        .create_user("owner", &hash, true)
        .await
        .expect("create user");
    store
        .create_token("session-token", user.id, None)
        .await
        .expect("token");
    let error = reset_password(&config, "owner", Some("a-new-password".to_owned()))
        .await
        .expect_err("direct Store reset must be refused");
    assert_eq!(error.to_string(), RESET_PASSWORD_REQUIRES_DAEMON_CONTROL);

    let after = store
        .get_user_by_username("owner")
        .await
        .expect("lookup")
        .expect("user");
    assert!(
        plurx_core::auth::verify_password("original-password", &after.password_hash),
        "the refusal must leave the password unchanged"
    );
    assert!(
        store
            .user_for_token("session-token")
            .await
            .expect("token lookup")
            .is_some(),
        "the refusal must not partially revoke sessions"
    );
}

#[tokio::test]
async fn a_password_reset_does_not_process_an_unusable_secret() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let config = config_in(tmp.path());
    let store = store_in(tmp.path());
    let hash = plurx_core::auth::hash_password("original-password").expect("hash");
    store
        .create_user("owner", &hash, true)
        .await
        .expect("create user");
    drop(store);

    let error = reset_password(&config, "owner", Some("short".to_owned()))
        .await
        .expect_err("direct reset must be refused");
    assert_eq!(error.to_string(), RESET_PASSWORD_REQUIRES_DAEMON_CONTROL);

    let store = store_in(tmp.path());
    // The real account's password is untouched by either refusal.
    let user = store
        .get_user_by_username("owner")
        .await
        .expect("lookup")
        .expect("user");
    assert!(plurx_core::auth::verify_password(
        "original-password",
        &user.password_hash
    ));
}

/// Maintenance commands must not become a second migration coordinator.
/// Reset refuses even earlier at its daemon-control boundary; metadata
/// reaches store selection but still cannot create an activated target.
#[tokio::test]
async fn maintenance_commands_refuse_an_unmigrated_data_directory() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let mut config = config_in(tmp.path());
    let store = store_in(tmp.path());
    let hash = plurx_core::auth::hash_password("original-password").expect("hash");
    store
        .create_user("owner", &hash, true)
        .await
        .expect("create user");
    drop(store);

    let reset = reset_password(&config, "owner", Some("a-new-password".to_owned()))
        .await
        .expect_err("reset must refuse a direct Store write");
    assert_eq!(reset.to_string(), RESET_PASSWORD_REQUIRES_DAEMON_CONTROL);
    let refresh = refresh_metadata(&mut config, None)
        .await
        .expect_err("refresh must refuse legacy SQLite");
    let message = format!("{refresh:#}");
    assert!(
        message.contains("only `plurxd run` may import"),
        "{message}"
    );
    assert!(!tmp.path().join("hiqlite.incoming").exists());
    assert!(!tmp.path().join("hiqlite").exists());

    let store = store_in(tmp.path());
    let user = store
        .get_user_by_username("owner")
        .await
        .expect("lookup")
        .expect("user");
    assert!(plurx_core::auth::verify_password(
        "original-password",
        &user.password_hash
    ));
}

async fn add_library(
    store: &Arc<dyn Store>,
    name: &str,
    kind: LibraryKind,
    anime: bool,
) -> Library {
    store
        .create_library(&plurx_core::domain::NewLibrary {
            name: name.to_owned(),
            kind,
            paths: vec![std::path::PathBuf::from("/media")],
            anime,
        })
        .await
        .expect("library")
}

/// Book and home-video libraries have no provider behind them, so a
/// refresh must skip them rather than fail the whole run on a missing
/// TMDB key it was never going to use.
#[tokio::test]
async fn a_refresh_skips_the_libraries_that_have_no_provider() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let store = store_in(tmp.path());
    add_library(&store, "Books", LibraryKind::Books, false).await;
    add_library(&store, "Home", LibraryKind::Home, false).await;
    let artwork = tmp.path().join("artwork");
    refresh_metadata_with_store(
        store,
        &artwork,
        None,
        "test-refresh",
        &plurx_core::cluster::coordination::UnclusteredJobAuthority,
    )
    .await
    .expect("a provider-less refresh must succeed");
}

/// Naming a library that does not exist is a mistake worth reporting: the
/// alternative is a run that silently refreshes nothing and exits 0.
#[tokio::test]
async fn a_refresh_of_an_unknown_library_fails_rather_than_doing_nothing() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let store = store_in(tmp.path());
    add_library(&store, "Movies", LibraryKind::Movies, false).await;
    let artwork = tmp.path().join("artwork");

    let error = format!(
        "{:#}",
        refresh_metadata_with_store(
            store,
            &artwork,
            Some(4242),
            "test-refresh",
            &plurx_core::cluster::coordination::UnclusteredJobAuthority,
        )
        .await
        .expect_err("no such library")
    );
    assert!(error.contains("no library with id 4242"), "{error}");
}

/// A TMDB-backed library with no key configured stops with the reason,
/// rather than reporting a successful refresh that fetched nothing.
#[tokio::test]
async fn a_provider_refresh_without_a_key_says_so() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let store = store_in(tmp.path());
    add_library(&store, "Movies", LibraryKind::Movies, false).await;
    let artwork = tmp.path().join("artwork");

    let error = format!(
        "{:#}",
        refresh_metadata_with_store(
            store,
            &artwork,
            None,
            "test-refresh",
            &plurx_core::cluster::coordination::UnclusteredJobAuthority
        )
        .await
        .expect_err("no TMDB key")
    );
    assert!(error.contains("TMDB API key is not configured"), "{error}");
}

/// With a key present and nothing to enrich, both provider paths run to
/// completion — an empty library is a no-op, not an error, and an anime
/// library routes to AniList rather than TMDB.
#[tokio::test]
async fn an_empty_provider_library_refreshes_to_an_empty_report() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let store = store_in(tmp.path());
    store
        .put_setting(keys::TMDB_API_KEY, "not-a-real-key")
        .await
        .expect("key");
    let movies = add_library(&store, "Movies", LibraryKind::Movies, false).await;
    let anime = add_library(&store, "Anime", LibraryKind::Shows, true).await;
    assert!(anime.anime, "the anime flag must be stored");
    let artwork = tmp.path().join("artwork");

    refresh_metadata_with_store(
        Arc::clone(&store),
        &artwork,
        Some(movies.id),
        "test-refresh",
        &plurx_core::cluster::coordination::UnclusteredJobAuthority,
    )
    .await
    .expect("empty TMDB refresh");
    refresh_metadata_with_store(
        store,
        &artwork,
        Some(anime.id),
        "test-refresh",
        &plurx_core::cluster::coordination::UnclusteredJobAuthority,
    )
    .await
    .expect("empty AniList refresh");
}

/// `PLURX_LOG_FORMAT` decides only the console sink's shape, and anything
/// that is not `json` is text — including a misspelling, which must not
/// refuse a boot.
#[test]
fn the_log_format_variable_is_json_or_text_and_never_an_error() {
    assert_eq!(LogFormat::parse(Some("json")), LogFormat::Json);
    assert_eq!(LogFormat::parse(Some("JSON")), LogFormat::Json);
    assert_eq!(LogFormat::parse(Some(" json ")), LogFormat::Json);
    assert_eq!(LogFormat::parse(Some("text")), LogFormat::Text);
    assert_eq!(LogFormat::parse(Some("jsonl")), LogFormat::Text);
    assert_eq!(LogFormat::parse(None), LogFormat::Text);
}

fn captured_console(format: LogFormat, ansi: bool) -> String {
    let logs = logbuf::LogBuffers::default();
    let captured = logbuf::testwriter::CapturedWriter::new();
    let subscriber = logging_subscriber(
        &logs,
        EnvFilter::new("trace"),
        format,
        ansi,
        captured.clone(),
    );
    tracing::subscriber::with_default(subscriber, || {
        tracing::warn!(detail = "value", "console line");
    });
    captured.text()
}

#[test]
fn json_format_emits_lines_a_parser_can_read() {
    let text = captured_console(LogFormat::Json, false);
    let lines = text.lines().filter(|line| !line.is_empty()).count();
    assert_eq!(lines, 1, "{text}");
    for line in text.lines().filter(|line| !line.is_empty()) {
        let parsed: serde_json::Value =
            serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}"));
        assert_eq!(parsed["level"], "WARN");
        assert_eq!(parsed["fields"]["message"], "console line");
        assert_eq!(parsed["fields"]["detail"], "value");
    }
}

/// Split-child events name their parent or an owned dedicated channel.
///
/// The S-14 moves put code from `transcode.rs`, `http/hls.rs` and
/// `vodserve.rs` into `#[path]` child modules, and an event's default
/// target is its `module_path!()`: without an explicit target a moved line
/// would be labelled `plurxd::transcode::manager_start` instead of
/// `plurxd::transcode` in the console, in journald and in the log view.
/// The walk covers every file on disk, so a new child is scanned without
/// being listed. Test children (`tests.rs`, `tests/`) are skipped.
#[test]
fn split_children_log_under_their_parent_target() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let http = manifest.join("../plurxd-http/src");
    let media = manifest.join("../plurxd-media-core/src");
    let mut events = 0;
    for (src, directory, target) in [
        (&media, "transcode", "plurxd::transcode"),
        (&http, "http/hls", "plurxd::http::hls"),
        (&media, "vod", "plurxd::vodserve"),
    ] {
        let mut files = Vec::new();
        let mut directories = vec![src.join(directory)];
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(&directory).expect("a split directory") {
                let path = entry.expect("a directory entry").path();
                if path.file_stem().and_then(|stem| stem.to_str()) == Some("tests") {
                    continue;
                }
                if path.is_dir() {
                    directories.push(path);
                } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                    files.push(path);
                }
            }
        }
        assert!(
            files.len() > 1,
            "{directory}: the walk reached no child modules"
        );
        let pinned = format!("\"{target}\",");
        for path in files {
            let source = std::fs::read_to_string(&path).expect("a readable child");
            for level in ["trace", "debug", "info", "warn", "error"] {
                let call = format!("tracing::{level}!(");
                for (at, _) in source.match_indices(&call) {
                    let arguments = source[at + call.len()..].trim_start();
                    let explicit = arguments.strip_prefix("target:").unwrap_or("").trim_start();
                    // These files also emit explicitly routed diagnostic events.
                    // Native FEL qualification uses the DV channel. Segment
                    // publication and confirmed presentation use the HLS channel.
                    // HDR10+ scan reads and peak measurements use dedicated channels.
                    let relative = path.strip_prefix(src).expect("split child under src");
                    let dedicated = [
                        ("plurxd::retained_reuse", "transcode/manager/create.rs"),
                        ("plurxd::retained_reuse", "vod/retained.rs"),
                        // Startup custody moved from the daemon's resource_runtime module.
                        ("plurxd::resource_runtime", "vod/resource_startup.rs"),
                        ("plurxd::dv", "transcode/manager/create.rs"),
                        ("plurxd::dv", "transcode/manager/native_fel.rs"),
                        ("plurxd::enhanced_hdr10_peak", "transcode/manager/create.rs"),
                        ("plurxd::hdr10plus", "transcode/manager/start.rs"),
                        ("plurxd::hdr10plus", "transcode/source_actor/growing.rs"),
                        ("plurxd::http::hls", "transcode/manager/describe.rs"),
                        ("plurxd::http::hls", "transcode/manager/publication.rs"),
                        ("plurxd::auto_prepare", "http/hls/create.rs"),
                        ("plurxd::auto_prepare", "http/hls/preparation.rs"),
                        // Finite trial startup, kept under the VOD-serve
                        // filter prefix that the two-node trial enables.
                        (
                            "plurxd::vodserve::finite_startup",
                            "transcode/adaptive_attempts.rs",
                        ),
                        ("plurxd::vodserve::finite_startup", "vod/finite_software.rs"),
                    ]
                    .iter()
                    .any(|(channel, owner)| {
                        relative == std::path::Path::new(owner)
                            && explicit.starts_with(&format!("\"{channel}\","))
                    });
                    assert!(
                        explicit.starts_with(&pinned) || dedicated,
                        "{}: the `{call}` at byte {at} logs under its own module path, \
                             not `{target}`",
                        path.display()
                    );
                    events += 1;
                }
            }
            // Other event and span forms take the same default; none is
            // used in a child today, so any one appearing is a new case.
            for form in ["tracing::event!(", "_span!(", "instrument"] {
                assert!(
                    !source.contains(form),
                    "{}: `{form}` in a split child needs its target pinned too",
                    path.display()
                );
            }
        }
    }
    assert!(
        events >= 299,
        "the scan found {events} events; the split moved 299"
    );
}

/// `tracing-subscriber` turns ANSI on whenever the `ansi` feature is
/// compiled and `NO_COLOR` is unset, with no TTY detection anywhere, so a
/// systemd unit or a container gets escape bytes in its journal unless
/// something sets the flag. This is that something.
#[test]
fn ansi_is_off_when_stdout_is_not_a_terminal_and_never_on_in_json() {
    const ESCAPE: &str = "\u{1b}[";
    assert!(
        !captured_console(LogFormat::Text, false).contains(ESCAPE),
        "escape bytes reached a non-terminal sink"
    );
    // The flag is load-bearing rather than decorative: with it on, the very
    // same line does carry escapes.
    assert!(
        captured_console(LogFormat::Text, true).contains(ESCAPE),
        "the ansi flag decided nothing"
    );
    // JSON forces it off whatever the terminal says, because an escape
    // sequence inside a JSON string field is a parse hazard, not a colour.
    assert!(!captured_console(LogFormat::Json, true).contains(ESCAPE));
}

#[test]
fn cluster_detail_stays_off_the_console_unless_it_is_a_warning() {
    // The console rule that predates the format switch, pinned so neither
    // format can quietly change which events reach stdout: cluster INFO
    // belongs on Settings -> Cluster, cluster WARN still reaches a service
    // supervisor, and everything else is unaffected.
    for format in [LogFormat::Text, LogFormat::Json] {
        let logs = logbuf::LogBuffers::default();
        let captured = logbuf::testwriter::CapturedWriter::new();
        let subscriber = logging_subscriber(
            &logs,
            EnvFilter::new("info"),
            format,
            false,
            captured.clone(),
        );
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(target: "plurx::cluster", "cluster detail");
            tracing::warn!(target: "plurx_core::cluster::migration::status", proof_attempt_sequence = 7, proof_in_flight = true, phase = "request_round_trip", "quorum proof expiry evidence");
            tracing::warn!(target: "plurx_core::cluster::migration::status", attempt_seq = 8, outage_ms = 900, suppressed = 3, "quorum watermark sampling recovered");
            tracing::info!(target: "plurxd::http", "ordinary detail");
        });
        let console = captured.text();
        assert!(!console.contains("cluster detail"), "{format:?}: {console}");
        assert!(
            console.contains("quorum proof expiry evidence"),
            "{format:?}: {console}"
        );
        assert!(console.contains("quorum watermark sampling recovered"));
        assert!(console.contains("ordinary detail"), "{format:?}: {console}");
        // The ring the product shows keeps the cluster detail the console
        // dropped, and keeps the two surfaces apart.
        assert_eq!(logs.cluster.tail("trace", 8).len(), 3);
        assert_eq!(logs.general.tail("trace", 8).len(), 1);
    }
}

/// The daemon installs exactly one subscriber, and losing that race is not
/// a reason to abort a boot — it can only mean logging already goes
/// somewhere. Both entry points have to survive being second.
#[test]
fn installing_logging_twice_does_not_abort_a_boot() {
    // A global subscriber outlives this test, so pin its filter to `off`
    // first: the only caller of either initialiser in this binary is right
    // here, and an `info` default would put daemon logging into every
    // other test's output.
    std::env::set_var("PLURX_LOG", "off");
    let logs = init_logging();
    assert!(
        logs.general.tail("trace", 8).is_empty() && logs.cluster.tail("trace", 8).is_empty(),
        "both fresh rings start empty"
    );
    // Second call, and the companion's own initialiser: neither may panic.
    let again = init_logging();
    assert!(!Arc::ptr_eq(&logs.general, &again.general));
    assert!(!Arc::ptr_eq(&logs.cluster, &again.cluster));
    init_companion_logging();
}

/// The Dolby Vision conversion is on unless an operator says otherwise,
/// and every spelling of "otherwise" that plurx accepts elsewhere works
/// here too.
///
/// Case matters because compose files are hand-written. `PLURX_DV_CONVERT=OFF`
/// is what someone types when they mean off, and a switch that answered
/// "on" to it would leave a node converting with nothing on the settings
/// page or in the boot log to explain why the variable did nothing.
#[test]
fn the_conversion_switch_reads_every_spelling_of_off() {
    // Default on: a Profile 7 title reaching a Dolby Vision client as
    // HDR10 is what this exists to stop, so it must not need enabling.
    assert!(dv_convert_enabled(None));

    for off in [
        "0", "false", "off", "no", "FALSE", "Off", "NO", " off ", "False",
    ] {
        assert!(!dv_convert_enabled(Some(off)), "{off:?} means off");
    }

    // Everything else is not a request to turn it off, and an unreadable
    // value must not silently disable a feature.
    for on in ["1", "true", "on", "yes", "", "maybe", "0.0"] {
        assert!(dv_convert_enabled(Some(on)), "{on:?} must leave it on");
    }
}

/// Seeding carries an operator's old variable across exactly once, and
/// never over an answer they have since given.
///
/// The second half is the part worth pinning. These settings are
/// replicated and the variables were per-node, so a node whose compose
/// file still says off must not be able to re-answer for the fleet on
/// every restart — that would make turning the switch on in Settings look
/// like it worked and then undo itself at the next deploy.
#[tokio::test]
async fn the_switch_seed_writes_once_and_never_over_an_operator() {
    let store: Arc<dyn plurx_core::store::Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));

    // Absent variables seed nothing: the defaults already answer.
    std::env::remove_var("PLURX_PGS_OVERLAY");
    std::env::remove_var("PLURX_DV_CONVERT");
    seed_switch_settings(&store)
        .await
        .expect("seed with no variables");
    assert_eq!(
        store.get_setting(keys::PGS_OVERLAY).await.expect("read"),
        None
    );
    assert_eq!(
        store.get_setting(keys::DV_CONVERT).await.expect("read"),
        None
    );

    // An explicit on carries across; so does an explicit off.
    std::env::set_var("PLURX_PGS_OVERLAY", "On");
    std::env::set_var("PLURX_DV_CONVERT", "off");
    seed_switch_settings(&store)
        .await
        .expect("seed from variables");
    assert_eq!(
        store
            .get_setting(keys::PGS_OVERLAY)
            .await
            .expect("read")
            .as_deref(),
        Some("1"),
        "a hand-written spelling has to carry across, not only `1`"
    );
    assert_eq!(
        store
            .get_setting(keys::DV_CONVERT)
            .await
            .expect("read")
            .as_deref(),
        Some("0")
    );

    // The operator now answers for themselves. A restart with the same
    // stale compose file must not take it back.
    store
        .put_setting(keys::PGS_OVERLAY, "0")
        .await
        .expect("operator turns it off");
    store
        .put_setting(keys::DV_CONVERT, "1")
        .await
        .expect("operator turns it on");
    seed_switch_settings(&store)
        .await
        .expect("seed after an operator answered");
    assert_eq!(
        store
            .get_setting(keys::PGS_OVERLAY)
            .await
            .expect("read")
            .as_deref(),
        Some("0"),
        "a stale variable reverted the operator on the next boot"
    );
    assert_eq!(
        store
            .get_setting(keys::DV_CONVERT)
            .await
            .expect("read")
            .as_deref(),
        Some("1"),
        "a stale variable reverted the operator on the next boot"
    );
    std::env::remove_var("PLURX_PGS_OVERLAY");
    std::env::remove_var("PLURX_DV_CONVERT");
}

/// A node that was never told either way must not claim the key for the
/// fleet. The conversion defaults on, so an unset or on variable already
/// answers the way the absent setting answers.
#[tokio::test]
async fn an_unconfigured_node_does_not_claim_the_conversion_key() {
    let store: Arc<dyn plurx_core::store::Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    std::env::remove_var("PLURX_PGS_OVERLAY");
    std::env::set_var("PLURX_DV_CONVERT", "1");
    seed_switch_settings(&store).await.expect("seed");
    assert_eq!(
        store.get_setting(keys::DV_CONVERT).await.expect("read"),
        None,
        "writing the default down makes a stored value the operator never chose, \
             and on a cluster lets a node that was never configured answer first"
    );
    std::env::remove_var("PLURX_DV_CONVERT");
}

async fn retirement_store(
    switch: Option<&str>,
    cadence: Option<&str>,
    library: bool,
) -> Arc<dyn plurx_core::store::Store> {
    let store: Arc<dyn plurx_core::store::Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    if let Some(value) = switch {
        store
            .put_setting(RETIRED_INDEX_CLUSTER_CACHE, value)
            .await
            .expect("the old switch");
    }
    if let Some(value) = cadence {
        store
            .put_setting(keys::VOD_INDEX_MINS, value)
            .await
            .expect("the old cadence");
    }
    if library {
        store
            .create_library(&plurx_core::domain::NewLibrary {
                name: "Movies".into(),
                kind: plurx_core::domain::LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
    }
    store
}

async fn analysis_pause(store: &Arc<dyn plurx_core::store::Store>) -> Option<String> {
    store
        .get_setting("jobs.paused.analysis")
        .await
        .expect("read")
}

/// An install that had analysis off (the switch off or absent on an install
/// with media, or a discovery cadence of 0) lands with Activity's analysis
/// pause; one that had it on, and a new install, keep analysis running.
/// Every case leaves the old switch at `1` for older binaries, a valid
/// cadence, and the marker.
#[tokio::test]
async fn retiring_the_index_cache_switch_maps_off_to_the_analysis_pause() {
    for (switch, cadence, library, paused) in [
        (Some("0"), None, true, true),
        (Some("off"), None, false, true),
        (None, None, true, true),
        (None, Some("0"), false, true),
        (Some("1"), Some("0"), true, true),
        (Some("1"), None, true, false),
        (Some("true"), Some("60"), true, false),
        (Some("1"), Some("5"), true, false),
        (Some("1"), Some("-1"), true, true),
        (None, None, false, false),
    ] {
        let store = retirement_store(switch, cadence, library).await;
        retire_index_cluster_cache_switch(&store)
            .await
            .expect("retire");
        let case = format!("switch {switch:?}, cadence {cadence:?}, library {library}");
        assert_eq!(
            analysis_pause(&store).await.as_deref(),
            paused.then_some("true"),
            "{case}"
        );
        assert_eq!(
            store
                .get_setting(RETIRED_INDEX_CLUSTER_CACHE)
                .await
                .expect("read")
                .as_deref(),
            Some("1"),
            "{case}"
        );
        assert_eq!(
            store
                .get_setting(keys::VOD_INDEX_MINS)
                .await
                .expect("read")
                .as_deref(),
            match cadence {
                Some("0" | "5" | "-1") => Some("15"),
                other => other,
            },
            "{case}"
        );
        assert!(
            store
                .get_setting(INDEX_CLUSTER_CACHE_RETIRED)
                .await
                .expect("read")
                .is_some(),
            "{case}"
        );
    }
}

/// The operator's own Activity choice outlives the inference, and the
/// migration runs once: a later `0` from an older node's Settings page does
/// not pause analysis on the next boot.
#[tokio::test]
async fn retiring_the_index_cache_switch_keeps_an_activity_choice_and_runs_once() {
    let store = retirement_store(Some("0"), None, true).await;
    store
        .put_setting("jobs.paused.analysis", "false")
        .await
        .expect("the operator pressed Run");
    retire_index_cluster_cache_switch(&store)
        .await
        .expect("retire");
    assert_eq!(analysis_pause(&store).await.as_deref(), Some("false"));

    let store = retirement_store(Some("1"), None, true).await;
    retire_index_cluster_cache_switch(&store)
        .await
        .expect("retire");
    store
        .put_setting(RETIRED_INDEX_CLUSTER_CACHE, "0")
        .await
        .expect("an older node's Settings page");
    retire_index_cluster_cache_switch(&store)
        .await
        .expect("again");
    assert_eq!(analysis_pause(&store).await, None);
}

/// The always-on switches are written on once, overwriting an old `0`, so
/// an older binary in a rolling deploy agrees with this one; a later boot
/// (after an operator or old node wrote `0` again) changes nothing.
#[tokio::test]
async fn always_on_playback_settings_are_seeded_once() {
    let store: Arc<dyn plurx_core::store::Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    store
        .put_setting("playback.display_aware_auto", "0")
        .await
        .expect("an old operator choice");
    seed_always_on_playback_settings(&store)
        .await
        .expect("seed");
    for key in ALWAYS_ON_PLAYBACK_SETTINGS {
        assert_eq!(
            store.get_setting(key).await.expect("read").as_deref(),
            Some("1"),
            "{key}"
        );
    }
    store
        .put_setting("playback.auto_abr", "0")
        .await
        .expect("written after the seed");
    seed_always_on_playback_settings(&store)
        .await
        .expect("reseed");
    assert_eq!(
        store
            .get_setting("playback.auto_abr")
            .await
            .expect("read")
            .as_deref(),
        Some("0"),
        "the seed runs once per cluster, not once per boot"
    );
}

/// The settings page and every session read this record, so the encoder it
/// names has to be the one the probe actually chose.
#[test]
fn the_system_record_reports_the_encoder_the_probe_selected() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let caps = plurx_core::transcode::EncoderCaps::default();
    let selected = caps.choose("").label().to_owned();
    let system = system_info(
        &config_in(tmp.path()),
        "/opt/jellyfin-ffmpeg/ffmpeg".to_owned(),
        "/opt/jellyfin-ffmpeg/ffprobe".to_owned(),
        "auto".to_owned(),
        caps.clone(),
        Measured {
            ffmpeg_version: Some("ffmpeg version 7.1.1".to_owned()),
            decode_probe_identity: DecodeProbeBinding::default(),
            measured_decoders:
                plurx_core::transcode::decoder_inventory::MeasuredDecoders::from_measured(&[
                    (
                        "h264",
                        plurx_core::transcode::DecodeBackend::Software,
                        "h264",
                    ),
                    (
                        "h264",
                        plurx_core::transcode::DecodeBackend::VideoToolbox,
                        "h264",
                    ),
                ]),
            pacing: crate::ffmpeg::PacingCaps {
                readrate: true,
                initial_burst: true,
            },
            dovi_rpu: true,
            dovi_reshape: true,
            dovi_reshape_hardware: Vec::new(),
            dovi_passthrough: true,
            dovi_passthrough_qsv: true,
            hdr10_passthrough: true,
            hdr10_passthrough_qsv: true,
            hdr10_passthrough_vaapi: true,
            encoder_selected: selected.clone(),
            decoders: vec!["h264".to_owned(), "hevc".to_owned()],
            tone_map: pipeprobe::PipelineReport::cpu_only("not probed"),
            dv_disk: crate::dv_disk::DvDiskCapabilities::default(),
        },
    );

    assert_eq!(system.data_dir, tmp.path().display().to_string());
    assert_eq!(system.ffmpeg, "/opt/jellyfin-ffmpeg/ffmpeg");
    assert_eq!(system.encoder_selected, selected);
    assert_eq!(system.hwaccel_pref, "auto");
    // The record has to carry the switch's answer, not a literal. A test
    // suite that only covers `dv_convert_enabled` leaves the wire between
    // it and this record uncovered: replacing the call with `true` would
    // pass everything else and quietly ignore the operator.
    assert_eq!(
        system.dolby_vision_convert,
        dv_convert_enabled(std::env::var("PLURX_DV_CONVERT").ok().as_deref()),
        "the reported conversion state is the one the switch decides"
    );
    assert!(system.dovi_rpu);
    assert!(system.dovi_reshape);
    assert!(system.pacing.readrate);
    // The tone-map answer a session consults is the one that was measured.
    assert_eq!(
        system.tone_map.selected(),
        plurx_core::transcode::Pipeline::Cpu
    );
    let wire = serde_json::to_value(&system).expect("serialize /api/v1/system info");
    assert_eq!(
        wire["measured_decoders"]["by_codec"]["h264"], "h264",
        "the v1 field keeps string values for existing API consumers"
    );
    assert_eq!(
        wire["measured_decoders"]["by_codec_and_backend_v2"]["h264"]["videotoolbox"], "h264",
        "the versioned sibling carries the backend-aware path"
    );
}

/// Both numbers, or the line cannot answer the question it exists for.
///
/// After an `EMFILE` the only thing worth knowing is which limit the
/// daemon was actually running under, and "soft 1024" without the hard
/// limit beside it does not say whether raising the unit's `LimitNOFILE`
/// would have helped. Synthetic values: the raise itself is process-wide
/// and is proved in `plurx_core::process::rlimit`.
#[test]
fn the_open_file_limit_is_logged_with_both_values() {
    let logs = captured(|| {
        report_open_file_limit(Ok(Some(plurx_core::process::rlimit::OpenFileLimit {
            soft_before: 256,
            soft_after: 524_288,
            hard: 524_288,
        })));
    });
    let messages = logs
        .tail("info", 8)
        .into_iter()
        .map(|entry| entry.message)
        .collect::<Vec<_>>();
    assert_eq!(
        messages,
        vec!["open files: soft 256 -> 524288 (hard 524288)".to_owned()]
    );
}

/// A resource limit is not a reason to refuse to serve.
#[test]
fn an_open_file_limit_that_cannot_be_raised_is_only_a_warning() {
    let logs = captured(|| {
        report_open_file_limit(Err(std::io::Error::other("refused")));
    });
    let entries = logs.tail("trace", 8);
    let [entry] = &entries[..] else {
        panic!("expected exactly one event, got {}", entries.len());
    };
    assert_eq!(entry.level, "WARN");
    assert!(
        entry.message.contains("continuing on the inherited limit"),
        "unexpected message: {}",
        entry.message
    );
}

/// SIGTERM is what `docker stop` sends, and it has to start the drain
/// rather than kill the process mid-stream.
#[cfg(unix)]
#[tokio::test]
async fn sigterm_starts_the_drain() {
    // Registering our own stream first replaces the default terminate
    // action process-wide, so raising the signal below cannot kill the
    // test runner even if the task under test has not been polled yet.
    let mut guard = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("SIGTERM stream");
    let waiting = tokio::spawn(shutdown_signal());
    tokio::task::yield_now().await;

    // SAFETY: raising a signal this process has a handler installed for.
    assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
    guard.recv().await;

    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("SIGTERM must end the wait")
        .expect("join");
}

/// `plurxd advertise` refuses a URL it could never reach, rather than
/// publishing a Bonjour record pointing at nothing.
#[tokio::test]
async fn the_advertise_subcommand_refuses_an_unreachable_url() {
    let tmp = crate::test_tempdir().expect("tempdir");
    let error = format!(
        "{:#}",
        dispatch(
            Command::Advertise {
                server: "ftp://10.42.1.9:21".to_owned(),
            },
            config_in(tmp.path()),
            None,
        )
        .await
        .expect_err("not an HTTP server")
    );
    assert!(error.contains("http or https"), "{error}");
}

#[test]
fn refresh_metadata_can_target_one_library() {
    let cli = Cli::try_parse_from(["plurxd", "refresh-metadata", "--library", "7"])
        .expect("refresh command");
    assert!(matches!(
        cli.command,
        Some(Command::RefreshMetadata { library: Some(7) })
    ));
}

#[tokio::test]
async fn sharing_tls_command_refuses_to_replace_an_existing_node_key() {
    let dir = tempfile::tempdir().expect("synthetic node key directory");
    // NodeTls refuses a group- or world-writable key directory, and a
    // temporary directory inherits the runner umask (002 on some hosts).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .expect("private synthetic node key directory");
    }
    let command = || SharingCommand::InitTls {
        key_directory: dir.path().to_path_buf(),
    };
    let cli = Cli::try_parse_from([
        "plurxd",
        "sharing",
        "init-tls",
        "--key-directory",
        dir.path().to_str().expect("synthetic UTF-8 path"),
    ])
    .expect("sharing provisioning command");
    assert!(matches!(cli.command, Some(Command::Sharing { .. })));
    dispatch(
        Command::Sharing { command: command() },
        Config::default(),
        None,
    )
    .await
    .expect("provision synthetic TLS identity");
    let original =
        std::fs::read(dir.path().join("sharing-tls.der")).expect("synthetic certificate");
    assert!(dispatch(
        Command::Sharing { command: command() },
        Config::default(),
        None
    )
    .await
    .is_err());
    assert_eq!(
        std::fs::read(dir.path().join("sharing-tls.der")).expect("retained certificate"),
        original
    );
}

#[test]
fn cluster_and_wal_commands_keep_credentials_and_mutation_out_of_argv() {
    let cluster = Cli::try_parse_from([
        "plurxd",
        "cluster",
        "status",
        "--server",
        "https://node-a.example",
        "--token-file",
        "/run/secrets/plurx-admin",
        "--json",
    ])
    .expect("cluster status command");
    assert!(matches!(
        cluster.command,
        Some(Command::Cluster {
            command: ClusterCommand::Status { json: true, .. }
        })
    ));
    assert!(Cli::try_parse_from(["plurxd", "cluster", "status", "--token", "secret"]).is_err());

    for (flags, shown) in [(&[][..], false), (&["--show-nodes"][..], true)] {
        let cli = Cli::try_parse_from(
            ["plurxd", "cluster", "clear-public-url"]
                .into_iter()
                .chain(flags.iter().copied()),
        )
        .expect("clear public URL command");
        let Some(Command::Cluster {
            command:
                ClusterCommand::ClearPublicUrl {
                    server, show_nodes, ..
                },
        }) = cli.command
        else {
            panic!("not the clear-public-url command");
        };
        assert_eq!(server, "http://127.0.0.1:32400");
        assert_eq!(show_nodes, shown);
    }

    let wal = Cli::try_parse_from([
        "plurxd",
        "wal",
        "recovery-plan",
        "--data-dir",
        "/srv/plurx",
        "--json",
    ])
    .expect("WAL recovery plan command");
    assert!(matches!(wal.command, Some(Command::Wal { .. })));
    assert!(Cli::try_parse_from(["plurxd", "wal", "apply-plan"]).is_err());
}

/// The recovery command sends the admin token on only to this machine's own
/// https address.
#[test]
fn the_recovery_command_follows_only_this_machines_own_https_redirect() {
    let path = "/api/v1/settings";
    for (server, location, followed) in [
        (
            "http://127.0.0.1:32400",
            Some("https://127.0.0.1:32443/api/v1/settings"),
            true,
        ),
        (
            "http://localhost:32400",
            Some("https://localhost/api/v1/settings"),
            true,
        ),
        (
            "http://[::1]:32400",
            Some("https://[::1]:32443/api/v1/settings"),
            true,
        ),
        ("http://127.0.0.1:32400", None, false),
        ("http://127.0.0.1:32400", Some("/api/v1/settings"), false),
        (
            "http://127.0.0.1:32400",
            Some("http://127.0.0.1:32443/api/v1/settings"),
            false,
        ),
        (
            "http://127.0.0.1:32400",
            Some("https://cinema.example/api/v1/settings"),
            false,
        ),
        (
            "http://127.0.0.1:32400",
            Some("https://127.0.0.1:32443/other"),
            false,
        ),
        (
            "http://10.42.0.3:32400",
            Some("https://10.42.0.3:32443/api/v1/settings"),
            false,
        ),
        (
            "https://127.0.0.1:32443",
            Some("https://127.0.0.1:32444/api/v1/settings"),
            false,
        ),
    ] {
        let asked = cluster_api_url(server, path).expect("server");
        assert_eq!(
            own_https_url(&asked, location).is_some(),
            followed,
            "{server} -> {location:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn cluster_token_reader_requires_the_opened_owner_only_regular_file() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let root = crate::test_tempdir().expect("token fixture");
    let token = root.path().join("admin-token");
    std::fs::write(&token, "fixture-token\n").expect("seed token");
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600))
        .expect("make token owner-only");
    assert_eq!(
        read_owner_only_token(Some(&token)).expect("read owner-only token"),
        "fixture-token"
    );

    let link = root.path().join("token-link");
    symlink(&token, &link).expect("seed symlink");
    assert!(read_owner_only_token(Some(&link)).is_err());

    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o640))
        .expect("make token group-readable");
    assert!(read_owner_only_token(Some(&token)).is_err());
}

#[test]
fn cluster_node_ids_are_encoded_as_one_path_segment() {
    assert_eq!(percent_encode_path_segment("node-a"), "node-a");
    assert_eq!(percent_encode_path_segment("node/a b"), "node%2Fa%20b");
}

/// The HTTP service alone performs the handoff and watches the Raft core.
/// The daemon owns the final store close, runtime teardown and exit status.
#[test]
fn the_daemon_exits_once_after_draining_a_dead_raft_core() {
    let source = include_str!("lib.rs");
    assert!(!source.contains(".hand_off_leadership_for_stop()"));
    assert!(!source.contains("state.cluster.core_failure()"));
    assert!(
        source.contains(".map_or(1, |error| error.code)"),
        "an error from the daemon is exit status 1"
    );
    assert!(
        source.contains("let shutdown = if native_commit || drained_a_dead_core(&result) {"),
        "a dead core's store close is bounded like a committed native close"
    );
    let daemon = source
        .split_once("fn daemon_main() -> anyhow::Result<()> {")
        .expect("daemon_main")
        .1
        .split_once("\n}\n")
        .expect("end of daemon_main")
        .0;
    let ran = daemon
        .find("runtime.block_on(daemon_run())")
        .expect("the daemon runs on its own runtime");
    let dropped = daemon
        .find("runtime.shutdown_timeout(RUNTIME_SHUTDOWN);")
        .expect("the runtime is shut down");
    let exited = daemon
        .find("std::process::exit(code)")
        .expect("an error exits with its status");
    assert!(
        ran < dropped && dropped < exited,
        "the runtime drops before the process exits"
    );
    assert_eq!(source.matches("std::process::exit(code)").count(), 1);
}

#[tokio::test]
async fn sqlite_recovery_composes_local_backend_with_restart_drain() {
    use plurx_core::cluster::migration::HIQLITE_INCOMING_DIRNAME;

    let data_dir = tempfile::tempdir().expect("recovery data directory");
    let mut config = plurx_core::config::Config::default();
    config.storage.data_dir = data_dir.path().to_owned();
    config.cluster.advertise_host = "127.0.0.1".into();
    drop(
        plurx_core::cluster::open_store(&config)
            .await
            .expect("create SQLite source for recovery"),
    );
    std::fs::create_dir(data_dir.path().join(HIQLITE_INCOMING_DIRNAME))
        .expect("mark an interrupted activation");

    let observation = crate::StartupObservationHttp::new(config.server.bind);
    let mut selected = crate::startup_store::StartupStore::open(&config, &observation)
        .await
        .expect("select through daemon startup");
    let prepared = selected.prepare().await.expect("prepare recovery store");
    assert!(!prepared.source_layout_ready);
    assert!(!data_dir.path().join(HIQLITE_INCOMING_DIRNAME).exists());
    assert!(!data_dir
        .path()
        .join(plurx_core::storage::mode::MANIFEST_FILENAME)
        .exists());
    assert!(!std::fs::read_dir(data_dir.path())
        .expect("list recovery directory")
        .any(|entry| {
            entry
                .expect("list recovery directory")
                .file_name()
                .to_string_lossy()
                .starts_with(plurx_core::storage::native::RETIRED_CLUSTER_PREFIX)
        }));
    let cluster =
        plurxd_cluster::cluster::Cluster::compose(prepared.cluster_parts, &prepared.applied);
    assert!(cluster.uses_local_backend());
    assert!(cluster.native_source_boot().is_none());
    assert!(cluster.try_restart_admission().await.is_some());

    let deadline = std::time::SystemTime::now() + std::time::Duration::from_secs(30);
    let deadline_ms = deadline
        .duration_since(std::time::UNIX_EPOCH)
        .expect("restart deadline follows the Unix epoch")
        .as_millis();
    let operations = cluster.operations();
    let drain = operations
        .prepare_restart_fence(u64::try_from(deadline_ms).expect("restart deadline fits u64"))
        .await
        .expect("arm local restart drain");
    assert!(cluster.try_restart_admission().await.is_none());
    operations.cancel_outage_fence(drain, 0).await;
    assert!(cluster.try_restart_admission().await.is_some());
}
