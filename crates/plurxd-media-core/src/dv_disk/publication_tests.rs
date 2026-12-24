//! Publication as a worker runs it, from the state a finished conversion
//! leaves, through the real source fence and the real FFprobe.
use super::recovery_guard_fixture::{
    prepare_test_verified_replacement, publication_context, stage_and_publish_without_probe,
    test_dv_media, TEST_NODE_ID,
};
use super::tests::{media_file, test_capacity};
use super::*;

struct Conversion {
    _root: tempfile::TempDir,
    source: PathBuf,
    file: MediaFile,
    paths: ConversionPaths,
    bytes: i64,
    original: Vec<u8>,
    replacement: Vec<u8>,
}

impl Conversion {
    async fn new(keep_original: bool) -> Self {
        let (original, replacement) = test_dv_media();
        Self::with_replacement(keep_original, original, replacement).await
    }

    async fn with_replacement(
        keep_original: bool,
        original: Vec<u8>,
        replacement: Vec<u8>,
    ) -> Self {
        let root = crate::test_tempdir().expect("library folder");
        let source = root.path().join("movie.mkv");
        std::fs::write(&source, &original).expect("source");
        let file = media_file(source.clone());
        let bytes = prepare_test_verified_replacement(&file, &replacement, keep_original)
            .await
            .expect("verified replacement");
        Self {
            paths: ConversionPaths::for_file(&file).expect("paths"),
            _root: root,
            source,
            file,
            bytes,
            original,
            replacement,
        }
    }

    async fn publish(&self) -> Result<PublicationOutcome, String> {
        publish_verified(
            &test_capacity(4).await,
            &self.file,
            TEST_NODE_ID,
            &CancellationToken::new(),
            self.bytes,
        )
        .await
    }

    async fn recover(&self) -> Result<PublicationOutcome, String> {
        recover_published(
            &test_capacity(4).await,
            &self.file,
            TEST_NODE_ID,
            self.bytes,
            &CancellationToken::new(),
        )
        .await
    }

    async fn finalize(&self) -> Result<Option<String>, String> {
        finalize_verified_original(
            &self.file,
            TEST_NODE_ID,
            self.bytes,
            &CancellationToken::new(),
        )
        .await
    }

    async fn manifest(&self) -> ScratchOwner {
        require_owned_scratch(&self.paths, &self.file, None)
            .await
            .expect("owned scratch")
            .owner
    }

    async fn change_manifest(&self, change: impl FnOnce(&mut ScratchOwner)) {
        let mut scratch = require_owned_scratch(&self.paths, &self.file, None)
            .await
            .expect("owned scratch");
        change(&mut scratch.owner);
        write_scratch_owner(&scratch.directory, &scratch.owner)
            .await
            .expect("manifest");
    }

    async fn remove_orphan_guard(&self) -> Result<(), String> {
        let intent = recovery_guard_intent(&self.file)
            .await
            .expect("manifest")
            .expect("intent");
        remove_orphan_recovery_guard(
            self.file.id,
            self.source.to_str().expect("path"),
            &intent.recovery_path,
            &intent.guard_id,
            TEST_NODE_ID,
            &CancellationToken::new(),
        )
        .await
    }

    async fn remove_orphan_scratch(&self) -> Result<(), String> {
        let intent = recovery_guard_intent(&self.file)
            .await
            .expect("manifest")
            .expect("intent");
        remove_orphan_recovery_scratch(
            self.file.id,
            self.source.to_str().expect("path"),
            &intent.guard_id,
            TEST_NODE_ID,
            &CancellationToken::new(),
        )
        .await
    }

    /// What a worker does with a `verified` row after a restart.
    async fn resume(&self) -> Result<PublicationOutcome, String> {
        if let Ok(outcome) = self.recover().await {
            return Ok(outcome);
        }
        verify_existing(
            &test_capacity(4).await,
            &self.file,
            TEST_NODE_ID,
            &CancellationToken::new(),
            None,
            self.bytes,
        )
        .await?;
        self.publish().await
    }

    /// Finish as the worker does around its ledger commit, and check all that
    /// is left on disk.
    async fn finish(&self, keep_original: bool, outcome: PublicationOutcome, case: &str) {
        let PublicationOutcome::Published(published) = outcome else {
            panic!("{case}: rolled back");
        };
        assert_eq!(published.probe.dolby_vision.profile, Some(8), "{case}");
        assert_eq!(published.size, self.replacement.len() as i64, "{case}");
        let retained = self.finalize().await.expect(case);
        assert_eq!(retained, published.original_path, "{case}");
        cleanup_after_commit(&self.file, TEST_NODE_ID, &CancellationToken::new()).await;

        assert_eq!(
            std::fs::read(&self.source).expect("public film"),
            self.replacement,
            "{case}"
        );
        if keep_original {
            assert_eq!(
                retained.as_deref(),
                self.paths.retained_original.to_str(),
                "{case}"
            );
            assert_eq!(
                std::fs::read(&self.paths.retained_original).expect("retained original"),
                self.original,
                "{case}"
            );
            assert_eq!(
                self.folder(),
                ["movie.mkv", "movie.mkv.p7.orig"],
                "{case}: no scratch is left"
            );
        } else {
            assert_eq!(retained, None, "{case}");
            assert!(published.recovery_guard_id.is_some(), "{case}");
            assert_eq!(
                self.folder(),
                [self.paths.directory_name.as_str(), "movie.mkv"],
                "{case}"
            );
            // The guard keeps its scratch, and names the public film itself.
            use std::os::unix::fs::MetadataExt;
            let inode = |path: &Path| std::fs::metadata(path).expect("metadata").ino();
            assert_eq!(
                inode(&self.paths.directory.join(PUBLIC_PROOF_FILE)),
                inode(&self.source),
                "{case}"
            );
            for name in [
                "source.p7.original",
                DISCARD_PENDING_FILE,
                "replacement.mkv",
            ] {
                assert!(!self.paths.directory.join(name).exists(), "{case}: {name}");
            }
        }
    }

    fn folder(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(self.source.parent().expect("folder"))
            .expect("folder")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("name")
            })
            // The empty private directory for deletions stays by design.
            .filter(|name| name != PRIVATE_DELETE_ANCHOR)
            .collect();
        names.sort();
        names
    }
}

#[tokio::test]
async fn a_finished_conversion_replaces_the_film() {
    for keep_original in [true, false] {
        let conversion = Conversion::new(keep_original).await;
        let outcome = conversion.publish().await.expect("published");
        conversion
            .finish(keep_original, outcome, &format!("keep {keep_original}"))
            .await;
    }
}

/// Each case leaves the files as a stop right after that step does. Renames
/// bypass the manifest, which a crash can leave one step behind.
#[tokio::test]
async fn a_publication_resumes_after_a_crash_at_every_step() {
    #[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
    enum Step {
        Ready,
        Guarded,
        Staged,
        Public,
        Retained,
        Quarantined,
        Deleted,
        Finalized,
    }
    use Step::*;
    for (keep_original, steps) in [
        (true, &[Ready, Staged, Public, Retained, Finalized][..]),
        (
            false,
            &[
                Ready,
                Guarded,
                Staged,
                Public,
                Quarantined,
                Deleted,
                Finalized,
            ][..],
        ),
    ] {
        for &stop in steps {
            let conversion = Conversion::new(keep_original).await;
            let paths = &conversion.paths;
            let pending = paths.directory.join(DISCARD_PENDING_FILE);
            for &step in steps.iter().filter(|step| **step <= stop) {
                match step {
                    Ready => {}
                    Guarded => std::fs::hard_link(
                        &paths.replacement,
                        paths.directory.join(PUBLIC_PROOF_FILE),
                    )
                    .expect("guard"),
                    Staged => {
                        std::fs::rename(&conversion.source, &paths.staged_original).expect("staged")
                    }
                    Public => {
                        std::fs::rename(&paths.replacement, &conversion.source).expect("public")
                    }
                    Retained => std::fs::rename(&paths.staged_original, &paths.retained_original)
                        .expect("retained"),
                    Quarantined => {
                        std::fs::rename(&paths.staged_original, &pending).expect("quarantined")
                    }
                    Deleted => {
                        let scratch = require_owned_scratch(paths, &conversion.file, None)
                            .await
                            .expect("scratch");
                        let mut owner = scratch.owner.clone();
                        owner.discard_pending = true;
                        write_scratch_owner(&scratch.directory, &owner)
                            .await
                            .expect("manifest");
                        std::fs::remove_file(&pending).expect("deleted");
                    }
                    Finalized => {
                        conversion.finalize().await.expect("finalized");
                    }
                }
            }
            let case = format!("keep {keep_original}, stopped after {stop:?}");
            let outcome = conversion.resume().await.expect(&case);
            conversion.finish(keep_original, outcome, &case).await;
        }
    }
}

#[tokio::test]
async fn a_replacement_that_fails_its_published_probe_is_rolled_back() {
    for keep_original in [true, false] {
        let (original, _) = test_dv_media();
        // Still Profile 7: a valid film, but not the promised replacement.
        let conversion =
            Conversion::with_replacement(keep_original, original.clone(), original.clone()).await;
        let outcome = conversion.publish().await.expect("rolled back");
        assert!(matches!(
            outcome,
            PublicationOutcome::SafelyRolledBack { .. }
        ));
        assert_eq!(
            std::fs::read(&conversion.source).expect("public film"),
            original
        );
        assert!(!conversion.paths.staged_original.exists());
        assert!(!conversion.paths.retained_original.exists());
        assert!(!conversion.paths.replacement.exists());
    }
}

#[tokio::test]
async fn a_source_changed_since_verification_is_not_replaced() {
    // Another file at the path, then the same file after a rescan-worthy
    // change of its row.
    for changed_bytes in [true, false] {
        let mut conversion = Conversion::new(true).await;
        let mut current = conversion.original.clone();
        if changed_bytes {
            *current.last_mut().expect("byte") ^= 1;
            std::fs::write(&conversion.source, &current).expect("changed in place");
            conversion.file = media_file(conversion.source.clone());
        } else {
            conversion.file.mtime -= 1;
        }
        assert!(conversion.publish().await.is_err());
        assert!(conversion.resume().await.is_err());
        assert_eq!(
            std::fs::read(&conversion.source).expect("source"),
            current,
            "the current film stays"
        );
        assert!(!conversion.paths.staged_original.exists());
        assert!(conversion.paths.replacement.exists());
    }
}

/// The retained name was free before staging and taken when it was needed.
#[tokio::test]
async fn a_rollback_ignores_someone_elses_retained_original() {
    let conversion = Conversion::new(true).await;
    let mut context = publication_context(&conversion.paths, &conversion.file, conversion.bytes)
        .await
        .expect("context");
    stage_and_publish_without_probe(&mut context)
        .await
        .expect("published");
    std::fs::write(&conversion.paths.retained_original, b"another film").expect("name taken");

    let loss = CancellationToken::new();
    let refused = retain_original_before_commit(&conversion.paths, &mut context, &loss)
        .await
        .expect_err("the name is taken");
    let outcome = rollback_published(&conversion.file, &mut context, &loss, refused)
        .await
        .expect("rolled back");

    assert!(matches!(
        outcome,
        PublicationOutcome::SafelyRolledBack { .. }
    ));
    assert_eq!(
        std::fs::read(&conversion.source).expect("source"),
        conversion.original
    );
    assert_eq!(
        std::fs::read(&conversion.paths.retained_original).expect("other film"),
        b"another film"
    );
}

/// A crash can come between deleting the original and the ledger commit, and
/// the probe of the next pass can fail for a passing reason.
#[tokio::test]
async fn a_failed_probe_after_the_original_is_deleted_does_not_block_the_commit() {
    let conversion = Conversion::new(false).await;
    conversion.publish().await.expect("published");
    conversion.finalize().await.expect("finalized");
    let mut context = publication_context(&conversion.paths, &conversion.file, conversion.bytes)
        .await
        .expect("context");

    rollback_published(
        &conversion.file,
        &mut context,
        &CancellationToken::new(),
        "ffprobe timed out".to_owned(),
    )
    .await
    .expect_err("there is no original to restore");

    assert_eq!(conversion.manifest().await.rollback_reason, None);
    let outcome = conversion.resume().await.expect("the next pass finishes");
    conversion.finish(false, outcome, "after the probe").await;
}

/// A library scan must not add the replacement it holds as a second film.
#[tokio::test]
async fn a_scan_skips_every_working_directory_name() {
    let conversion = Conversion::new(true).await;
    let paths = &conversion.paths;
    for name in [
        paths.directory_name.clone(),
        format!("{}.{}", paths.cleanup_name, uuid::Uuid::new_v4()),
    ] {
        assert!(
            plurx_core::scan::is_dv_disk_work_directory(OsStr::new(&name)),
            "{name}"
        );
    }
}

/// Finalization stopped before it deleted anything, and the public film can no
/// longer be shown to be what was verified.
#[tokio::test]
async fn a_quarantined_original_is_restored_when_the_published_film_fails() {
    for recorded in [true, false] {
        let conversion = Conversion::new(false).await;
        conversion.publish().await.expect("published");
        std::fs::rename(
            &conversion.paths.staged_original,
            conversion.paths.directory.join(DISCARD_PENDING_FILE),
        )
        .expect("quarantined");
        let mut context =
            publication_context(&conversion.paths, &conversion.file, conversion.bytes)
                .await
                .expect("context");
        if recorded {
            context.scratch.owner.discard_pending = true;
            write_scratch_owner(&context.scratch.directory, &context.scratch.owner)
                .await
                .expect("manifest");
        }
        let outcome = rollback_published(
            &conversion.file,
            &mut context,
            &CancellationToken::new(),
            "ffprobe failed".to_owned(),
        )
        .await
        .expect("rolled back");
        assert!(matches!(
            outcome,
            PublicationOutcome::SafelyRolledBack { .. }
        ));
        assert_eq!(
            std::fs::read(&conversion.source).expect("film"),
            conversion.original
        );
        assert_eq!(held_original(&conversion.file).await, None);
        assert!(!conversion.manifest().await.discard_pending);
    }
}

/// A file of that name with other bytes is not the original: it stays.
#[tokio::test]
async fn an_unproven_quarantined_original_is_held() {
    let conversion = Conversion::new(false).await;
    conversion.publish().await.expect("published");
    let pending = conversion.paths.directory.join(DISCARD_PENDING_FILE);
    let mut other = conversion.original.clone();
    *other.last_mut().expect("byte") ^= 1;
    std::fs::remove_file(&conversion.paths.staged_original).expect("gone");
    std::fs::write(&pending, &other).expect("other bytes");
    let mut context = publication_context(&conversion.paths, &conversion.file, conversion.bytes)
        .await
        .expect("context");
    rollback_published(
        &conversion.file,
        &mut context,
        &CancellationToken::new(),
        "ffprobe failed".to_owned(),
    )
    .await
    .expect_err("held");
    assert_eq!(std::fs::read(&pending).expect("held"), other);
    assert_eq!(held_original(&conversion.file).await, Some(pending));
    assert_eq!(
        std::fs::read(&conversion.source).expect("film"),
        conversion.replacement
    );
    assert_eq!(conversion.manifest().await.rollback_reason, None);
}

#[tokio::test]
async fn an_untouched_conversion_can_only_change_to_keeping_its_original() {
    let loss = CancellationToken::new();
    let conversion = Conversion::new(false).await;
    std::fs::hard_link(
        &conversion.paths.replacement,
        conversion.paths.directory.join(PUBLIC_PROOF_FILE),
    )
    .expect("guard of an earlier pass");
    keep_verified_original(&conversion.file, &loss)
        .await
        .expect("kept");
    let outcome = conversion.resume().await.expect("published");
    conversion.finish(true, outcome, "kept after all").await;

    let staged = Conversion::new(false).await;
    std::fs::rename(&staged.source, &staged.paths.staged_original).expect("staged");
    keep_verified_original(&staged.file, &loss)
        .await
        .expect_err("the recorded choice stands");
    let outcome = staged.resume().await.expect("published");
    staged.finish(false, outcome, "already staged").await;
}

/// Only another object, size or content is a change. A film that cannot be
/// read, or a lost lease, says nothing about it.
#[tokio::test]
async fn an_unreadable_film_is_not_a_changed_one() {
    let conversion = Conversion::new(true).await;
    let change = |loss: CancellationToken| {
        let file = conversion.file.clone();
        // Another node has to hash the film to know it.
        async move { verified_source_change(&file, "another-node", &loss).await }
    };
    {
        let _unreachable =
            crate::source_fence::OpenFaultForTest::new(&conversion.source, libc::EIO);
        change(CancellationToken::new())
            .await
            .expect_err("not told by an I/O error");
    }
    let lost = CancellationToken::new();
    lost.cancel();
    change(lost).await.expect_err("not told without the lease");
    assert_eq!(change(CancellationToken::new()).await, Ok(None));

    let mut other = conversion.original.clone();
    *other.last_mut().expect("byte") ^= 1;
    std::fs::write(&conversion.source, &other).expect("other film");
    let file = media_file(conversion.source.clone());
    assert!(
        verified_source_change(&file, "another-node", &CancellationToken::new())
            .await
            .expect("told")
            .is_some()
    );
}

/// The manifest's version is unchanged, so either build reads the other's.
#[tokio::test]
async fn a_manifest_of_an_older_build_is_not_taken_for_a_checked_one() {
    let conversion = Conversion::new(false).await;
    let owner = conversion.manifest().await;
    assert!(owner.publication_checked);
    let mut older = serde_json::to_value(&owner).expect("JSON");
    for field in ["publication_checked", "fit"] {
        older
            .as_object_mut()
            .expect("object")
            .remove(field)
            .expect("new field");
    }
    let read: ScratchOwner = serde_json::from_value(older).expect("readable");
    assert!(!read.publication_checked);
    assert_eq!(read.version, SCRATCH_OWNER_VERSION);
}

/// Also when the refusal only shows at the first move itself.
#[tokio::test]
async fn a_refused_exclusive_rename_moves_neither_film() {
    let conversion = Conversion::new(true).await;
    let loss = CancellationToken::new();
    assert_eq!(
        exclusive_rename_refused(&conversion.file, &loss).await,
        Ok(false)
    );
    let refused = RefusedExclusiveRenames::below(conversion.source.parent().expect("folder"));
    assert_eq!(
        exclusive_rename_refused(&conversion.file, &loss).await,
        Ok(true)
    );
    assert!(conversion.publish().await.is_err());
    assert_eq!(
        std::fs::read(&conversion.source).expect("film"),
        conversion.original
    );
    assert_eq!(
        std::fs::read(&conversion.paths.replacement).expect("replacement"),
        conversion.replacement
    );
    drop(refused);
    let outcome = conversion.publish().await.expect("published");
    conversion.finish(true, outcome, "after the refusal").await;
}

/// The move of the original is on disk, but the manifest still says staged.
#[tokio::test]
async fn a_stop_before_its_record_does_not_keep_the_scratch_for_ever() {
    for case in ["retained", "retained before the commit", "quarantined"] {
        let keep_original = case != "quarantined";
        let conversion = Conversion::new(keep_original).await;
        let mut outcome = conversion.publish().await.expect("published");
        if keep_original {
            conversion
                .change_manifest(|owner| owner.staged = Some(true))
                .await;
        } else {
            assert_eq!(conversion.manifest().await.staged, Some(true));
            std::fs::rename(
                &conversion.paths.staged_original,
                conversion.paths.directory.join(DISCARD_PENDING_FILE),
            )
            .expect("quarantined");
        }
        if case != "retained before the commit" {
            outcome = conversion.resume().await.expect(case);
        }
        if keep_original {
            // Both steps settle it, and the scratch is gone once finished.
            if case != "retained" {
                conversion.finalize().await.expect(case);
            }
            assert_eq!(conversion.manifest().await.staged, Some(false), "{case}");
        }
        conversion.finish(keep_original, outcome, case).await;
        if !keep_original {
            let owner = conversion.manifest().await;
            assert_eq!((owner.staged, owner.discard_pending), (Some(false), false));
            conversion.remove_orphan_guard().await.expect(case);
            conversion.remove_orphan_scratch().await.expect(case);
            assert!(!conversion.paths.directory.exists(), "{case}");
        }
    }
}

/// An unfinished conversion loses its row with its library. What cannot be
/// seen, as in a stale folder listing, still counts if the manifest says it.
#[tokio::test]
async fn an_orphaned_scratch_that_may_hold_the_original_is_not_deleted() {
    for guard_removed in [false, true] {
        for case in [
            "staged, seen",
            "staged",
            "published",
            "deletion begun, no film at the path",
            "older manifest, rollback not finished",
        ] {
            let conversion = Conversion::new(false).await;
            let guard = conversion.paths.directory.join(PUBLIC_PROOF_FILE);
            if guard_removed {
                // The state changes after the first of the two steps.
                conversion.remove_orphan_guard().await.expect(case);
            }
            let unseen = conversion._root.path().join("unseen");
            match case {
                "staged, seen" => {
                    std::fs::rename(&conversion.source, &conversion.paths.staged_original)
                        .expect("staged");
                }
                _ => std::fs::rename(&conversion.source, &unseen).expect("unseen"),
            }
            if case != "staged" && case != "staged, seen" && !case.starts_with("deletion") {
                std::fs::write(&conversion.source, &conversion.replacement).expect("published");
            }
            if !guard_removed {
                std::fs::hard_link(&conversion.paths.replacement, &guard).expect("guard");
            }
            conversion
                .change_manifest(|owner| match case {
                    "deletion begun, no film at the path" => {
                        owner.staged = Some(false);
                        owner.discard_pending = true;
                    }
                    "older manifest, rollback not finished" => {
                        owner.staged = None;
                        owner.rollback_reason = Some("its check failed".to_owned());
                        owner.rollback_restore = Some(owner.source.clone());
                    }
                    "staged, seen" => owner.staged = None,
                    _ => owner.staged = Some(true),
                })
                .await;
            if guard_removed {
                conversion.remove_orphan_scratch().await.expect_err(case);
            } else {
                conversion.remove_orphan_guard().await.expect_err(case);
                assert!(guard.exists(), "{case}");
            }
            assert!(conversion.paths.replacement.exists(), "{case}");
        }
    }
}

#[tokio::test]
async fn a_finished_orphaned_scratch_is_removed() {
    for case in [
        "committed, film removed",
        "older manifest, rolled back",
        "never staged",
    ] {
        let conversion = Conversion::new(false).await;
        if case == "committed, film removed" {
            conversion.publish().await.expect("published");
            conversion.finalize().await.expect("finalized");
            std::fs::remove_file(&conversion.source).expect("removed");
        } else {
            conversion
                .change_manifest(|owner| {
                    owner.staged = Some(true);
                    if case != "never staged" {
                        owner.staged = None;
                        owner.rollback_reason = Some("its check failed".to_owned());
                        owner.rollback_restore = Some(owner.source.clone());
                    }
                })
                .await;
        }
        conversion.remove_orphan_guard().await.expect(case);
        conversion.remove_orphan_scratch().await.expect(case);
        assert!(!conversion.paths.directory.exists(), "{case}");
    }
}
