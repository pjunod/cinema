//! Publication as a worker runs it, from the state a finished conversion
//! leaves, through the real source fence and the real FFprobe.
use super::recovery_guard_fixture::{
    prepare_test_verified_replacement, publication_context, stage_and_publish_without_probe,
    test_dv_media, TEST_NODE_ID,
};
use super::tests::{capacity_over, media_file, migrated_store};
use super::*;

/// A node's own pools, over one Store for all the nodes of a test. These tests
/// publish hundreds of films, nothing in them writes to the Store, and a new
/// one runs every migration: in a debug build that is most of a step's work.
async fn node_capacity() -> crate::transcode::TranscodeManager {
    static STORE: tokio::sync::OnceCell<Arc<dyn plurx_core::store::Store>> =
        tokio::sync::OnceCell::const_new();
    capacity_over(Arc::clone(STORE.get_or_init(|| migrated_store(4)).await))
}

pub(super) struct Conversion {
    root: PathBuf,
    _temporary: Option<tempfile::TempDir>,
    source: PathBuf,
    pub(super) file: MediaFile,
    pub(super) paths: ConversionPaths,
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
        let folder = root.path().to_path_buf();
        let mut created = Self::create(folder, keep_original, original, replacement).await;
        created._temporary = Some(root);
        created
    }

    pub(super) async fn create(
        root: PathBuf,
        keep_original: bool,
        original: Vec<u8>,
        replacement: Vec<u8>,
    ) -> Self {
        let source = root.join("movie.mkv");
        std::fs::write(&source, &original).expect("source");
        let file = media_file(source.clone());
        let bytes = prepare_test_verified_replacement(&file, &replacement, keep_original)
            .await
            .expect("verified replacement");
        Self::attach(file, bytes, original, replacement)
    }

    /// One that this or another node has created.
    pub(super) fn attach(
        file: MediaFile,
        bytes: i64,
        original: Vec<u8>,
        replacement: Vec<u8>,
    ) -> Self {
        let source = file.path.clone();
        Self {
            root: source.parent().expect("folder").to_path_buf(),
            _temporary: None,
            paths: ConversionPaths::for_file(&file).expect("paths"),
            source,
            file,
            bytes,
            original,
            replacement,
        }
    }

    pub(super) fn bytes(&self) -> i64 {
        self.bytes
    }

    async fn publish(&self) -> Result<PublicationOutcome, String> {
        publish_verified(
            &node_capacity().await,
            &self.file,
            TEST_NODE_ID,
            &CancellationToken::new(),
            self.bytes,
        )
        .await
    }

    async fn recover(&self) -> Result<PublicationOutcome, String> {
        recover_published(
            &node_capacity().await,
            &self.file,
            TEST_NODE_ID,
            self.bytes,
            &CancellationToken::new(),
        )
        .await
    }

    pub(super) async fn finalize(&self) -> Result<Option<String>, String> {
        finalize_verified_original(
            &self.file,
            TEST_NODE_ID,
            self.bytes,
            &CancellationToken::new(),
        )
        .await
    }

    pub(super) async fn manifest(&self) -> ScratchOwner {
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
            &node_capacity().await,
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
        let _ = cleanup_after_commit(&self.file, &CancellationToken::new()).await;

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
        assert_eq!(held_original(&conversion.file).await, Ok(None));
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
    let held = held_original(&conversion.file)
        .await
        .expect("asked")
        .expect("known");
    assert_eq!((held.path, held.is_certain), (pending, true));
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
        how_films_move(&conversion.file, &loss).await,
        Ok(FilmMoves::ByRename)
    );
    let refused = RefusedExclusiveRenames::below(conversion.source.parent().expect("folder"));
    assert_eq!(
        how_films_move(&conversion.file, &loss).await,
        Ok(FilmMoves::Refused)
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
            let unseen = conversion.root.join("unseen");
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

const OTHER_NODE: &str = "another node";

/// The library folder refuses exclusive renames, and has links.
struct ByLinks {
    filesystem: LinkingFilesystem,
    _refused: RefusedExclusiveRenames,
}

impl Conversion {
    fn by_links(&self) -> ByLinks {
        let folder = self.source.parent().expect("folder");
        ByLinks {
            filesystem: LinkingFilesystem::below(folder),
            _refused: RefusedExclusiveRenames::below(folder),
        }
    }

    pub(super) async fn publish_until(
        &self,
        loss: &CancellationToken,
    ) -> Result<PublicationOutcome, String> {
        let capacity = node_capacity().await;
        publish_verified(&capacity, &self.file, TEST_NODE_ID, loss, self.bytes).await
    }

    /// What the worker of another node does with the row.
    pub(super) async fn take_over(&self) -> Result<PublicationOutcome, String> {
        let loss = CancellationToken::new();
        let capacity = node_capacity().await;
        finish_interrupted_move(&self.file, &loss).await?;
        return_unpublished_original(&self.file, OTHER_NODE, &loss).await?;
        let recovered =
            recover_published(&capacity, &self.file, OTHER_NODE, self.bytes, &loss).await;
        if recovered.is_ok() {
            return recovered;
        }
        verify_existing(&capacity, &self.file, OTHER_NODE, &loss, None, self.bytes).await?;
        publish_verified(&capacity, &self.file, OTHER_NODE, &loss, self.bytes).await
    }

    /// The names in the scratch that begin like this.
    pub(super) fn in_scratch(&self, prefix: &str) -> Vec<PathBuf> {
        let names = std::fs::read_dir(&self.paths.directory)
            .into_iter()
            .flatten();
        let mut names: Vec<_> = names.map(|entry| entry.expect("entry").path()).collect();
        names.retain(|path| {
            let name = path.file_name().and_then(OsStr::to_str).expect("name");
            name.starts_with(prefix)
        });
        names.sort();
        names
    }

    /// The published film and its original are where they belong, after the
    /// rounds that visit a committed row.
    async fn assert_published(&self, case: &str) {
        let _ = cleanup_after_commit(&self.file, &CancellationToken::new()).await;
        for (path, film) in [
            (&self.source, &self.replacement),
            (&self.paths.retained_original, &self.original),
        ] {
            let there = std::fs::read(path).expect(case);
            assert!(there == *film, "{case}: {}", path.display());
        }
        assert_eq!(self.folder(), ["movie.mkv", "movie.mkv.p7.orig"], "{case}");
    }

    /// Every file with the original's bytes, wherever it is.
    fn originals(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for folder in [&self.root, &self.paths.directory] {
            for entry in std::fs::read_dir(folder).into_iter().flatten() {
                let path = entry.expect("entry").path();
                if path.is_file() && std::fs::read(&path).expect("read") == self.original {
                    found.push(path);
                }
            }
        }
        found
    }
}

#[tokio::test]
async fn a_film_is_replaced_by_links_where_exclusive_renames_are_refused() {
    let conversion = Conversion::new(true).await;
    let _by_links = conversion.by_links();
    assert_eq!(
        how_films_move(&conversion.file, &CancellationToken::new()).await,
        Ok(FilmMoves::ByLinks)
    );
    let outcome = conversion.publish().await.expect("published");
    // Its scratch is gone, and with it every other name of either film.
    conversion.finish(true, outcome, "by links").await;
    for path in [&conversion.source, &conversion.paths.retained_original] {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(std::fs::metadata(path).expect("film").nlink(), 1);
    }
}

/// The first node stops after any step of any move, and another finishes.
#[tokio::test]
async fn another_node_finishes_a_move_by_links_that_stopped_anywhere() {
    let mut stops = 0;
    for step in 0.. {
        let conversion = Conversion::new(true).await;
        let by_links = conversion.by_links();
        let loss = CancellationToken::new();
        by_links.filesystem.stop_after(step, &loss);
        let _ = conversion.publish_until(&loss).await;
        if !by_links.filesystem.take_over() {
            break;
        }
        stops += 1;
        let case = format!("stopped at step {step}");
        assert!(!conversion.originals().is_empty(), "{case}");
        let outcome = conversion.take_over().await.expect(&case);
        conversion.finish(true, outcome, &case).await;
    }
    assert!(stops >= 15, "{stops}");
}

#[tokio::test]
async fn another_node_finishes_a_rollback_by_links_that_stopped_anywhere() {
    let mut stops = 0;
    for step in 0.. {
        let conversion = Conversion::new(true).await;
        let by_links = conversion.by_links();
        conversion.publish().await.expect("published");
        let mut context =
            publication_context(&conversion.paths, &conversion.file, conversion.bytes)
                .await
                .expect("context");
        let loss = CancellationToken::new();
        by_links.filesystem.stop_after(step, &loss);
        let reason = "its check failed".to_owned();
        let _ = rollback_published(&conversion.file, &mut context, &loss, reason).await;
        let stopped = by_links.filesystem.take_over();
        let case = format!("stopped at step {step}");
        if stopped {
            stops += 1;
            assert!(!conversion.originals().is_empty(), "{case}");
            assert!(matches!(
                conversion.take_over().await.expect(&case),
                PublicationOutcome::SafelyRolledBack { .. }
            ));
        }
        cleanup_after_failure(&conversion.file, &CancellationToken::new()).await;
        assert_eq!(
            std::fs::read(&conversion.source).expect("film"),
            conversion.original,
            "{case}"
        );
        assert_eq!(conversion.folder(), ["movie.mkv"], "{case}");
        if !stopped {
            break;
        }
    }
    assert!(stops >= 15, "{stops}");
}

/// The film is away in the middle of a rollback, and the next node's client
/// still remembers one at the path. Linux then says that the name is taken,
/// before NFS is asked. The film goes back at the first try all the same.
#[tokio::test]
async fn another_node_ends_a_rollback_where_its_client_still_has_the_film() {
    let mut away = 0;
    for step in 0.. {
        let conversion = Conversion::new(true).await;
        let by_links = conversion.by_links();
        conversion.publish().await.expect("published");
        let mut context =
            publication_context(&conversion.paths, &conversion.file, conversion.bytes)
                .await
                .expect("context");
        let loss = CancellationToken::new();
        by_links.filesystem.stop_after(step, &loss);
        let reason = "its check failed".to_owned();
        let _ = rollback_published(&conversion.file, &mut context, &loss, reason).await;
        if !by_links.filesystem.take_over() {
            break;
        }
        if conversion.source.exists() {
            continue;
        }
        away += 1;
        let gone = conversion.originals()[0].clone();
        by_links
            .filesystem
            .remember_until_own_change(&conversion.source, Some(&gone));
        let case = format!("stopped at step {step}");
        assert!(matches!(
            conversion.take_over().await.expect(&case),
            PublicationOutcome::SafelyRolledBack { .. }
        ));
        assert_eq!(
            std::fs::read(&conversion.source).expect(&case),
            conversion.original,
            "{case}"
        );
    }
    assert!(away >= 3, "{away}");
}

/// What the next node's client has in its cache for a name.
enum Answer {
    TheOriginal,
    Nothing,
}

/// The next node's client answers from its cache: a name that is gone is still
/// there and is the original, or a name that is there is not. Whatever it then
/// does, and it also tries to clean up, the original stays.
///
/// One case at a time, and one test for each name: all cases side by side took
/// the whole host from the tests that run beside them.
async fn no_outdated_answer_costs_the_original(name: &str, cases: &[(Answer, bool)]) {
    for (answer, listings) in cases {
        let listings = *listings;
        for step in 0.. {
            let conversion = Conversion::new(true).await;
            let by_links = conversion.by_links();
            let loss = CancellationToken::new();
            by_links.filesystem.stop_after(step, &loss);
            let _ = conversion.publish_until(&loss).await;
            let stopped = by_links.filesystem.take_over();
            let path = &match name {
                "film" => conversion.source.clone(),
                "staged" => conversion.paths.staged_original.clone(),
                "retained" => conversion.paths.retained_original.clone(),
                // The one that is there, or one that is long gone.
                prefix => conversion.in_scratch(prefix).pop().unwrap_or_else(|| {
                    conversion
                        .paths
                        .directory
                        .join(format!("{prefix}film-gone"))
                }),
            };
            // Beside every other name, so that only a link of it is found.
            let now = conversion.originals()[0].clone();
            let now = matches!(answer, Answer::TheOriginal).then_some(now.as_path());
            by_links.filesystem.remember(path, now, listings);
            let case = format!("{name}, step {step}, listings {listings}");
            let none = CancellationToken::new();
            let _ = finish_interrupted_move(&conversion.file, &none).await;
            assert!(!conversion.originals().is_empty(), "{case}: finished");
            cleanup_after_failure(&conversion.file, &none).await;
            let _ = cleanup_after_commit(&conversion.file, &none).await;
            assert!(!conversion.originals().is_empty(), "{case}: cleaned");
            let _ = return_unpublished_original(&conversion.file, OTHER_NODE, &none).await;
            cleanup_after_failure(&conversion.file, &none).await;
            assert!(!conversion.originals().is_empty(), "{case}: returned");
            if !stopped {
                break;
            }
        }
    }
}

#[tokio::test]
async fn no_outdated_answer_about_the_film_costs_the_original() {
    use Answer::*;
    let cases = [(TheOriginal, false), (TheOriginal, true), (Nothing, true)];
    no_outdated_answer_costs_the_original("film", &cases).await;
}

#[tokio::test]
async fn no_outdated_answer_about_the_staged_name_costs_the_original() {
    use Answer::*;
    let cases = [(TheOriginal, true), (Nothing, true)];
    no_outdated_answer_costs_the_original("staged", &cases).await;
}

#[tokio::test]
async fn no_outdated_answer_about_the_retained_name_costs_the_original() {
    use Answer::*;
    let cases = [(TheOriginal, false), (TheOriginal, true)];
    no_outdated_answer_costs_the_original("retained", &cases).await;
}

#[tokio::test]
async fn no_outdated_answer_about_a_parked_name_costs_the_original() {
    use Answer::*;
    let cases = [
        (TheOriginal, false),
        (TheOriginal, true),
        (Nothing, false),
        (Nothing, true),
    ];
    no_outdated_answer_costs_the_original(".plurx-parked-", &cases).await;
}

#[tokio::test]
async fn no_outdated_answer_about_a_settled_name_costs_the_original() {
    use Answer::*;
    let cases = [
        (TheOriginal, false),
        (TheOriginal, true),
        (Nothing, false),
        (Nothing, true),
    ];
    no_outdated_answer_costs_the_original(".plurx-settled-", &cases).await;
}

#[tokio::test]
async fn no_outdated_answer_about_the_move_record_costs_the_original() {
    use Answer::*;
    let cases = [(TheOriginal, true), (Nothing, false), (Nothing, true)];
    no_outdated_answer_costs_the_original(".plurx-move.", &cases).await;
}

/// The next node's client still answers as before the move, for its listings
/// until the node itself changes the folder, and for names that are gone after
/// that as well. It finishes the move and the publication all the same.
#[tokio::test]
async fn another_node_finishes_a_move_that_its_client_has_not_seen() {
    let mut opened_a_gone_name = 0;
    for step in 0.. {
        let conversion = Conversion::new(true).await;
        let by_links = conversion.by_links();
        let original = inode(&conversion.source);
        let loss = CancellationToken::new();
        by_links.filesystem.stop_after(step, &loss);
        let _ = conversion.publish_until(&loss).await;
        if !by_links.filesystem.take_over() {
            break;
        }
        let case = format!("stopped at step {step}");
        let old = &by_links.filesystem;
        if !conversion.source.exists() || inode(&conversion.source) != original {
            opened_a_gone_name += usize::from(!conversion.source.exists());
            let now = conversion.originals()[0].clone();
            old.remember_until_own_change(&conversion.source, Some(&now));
        }
        for prefix in [".plurx-move.", ".plurx-parked-", ".plurx-settled-"] {
            for name in conversion.in_scratch(prefix) {
                old.remember_until_own_change(&name, None);
            }
        }
        for name in [
            &conversion.paths.staged_original,
            &conversion.paths.retained_original,
        ] {
            let now = conversion.originals()[0].clone();
            old.remember_until_own_change(name, (!name.exists()).then_some(&*now));
        }
        if !conversion.paths.replacement.exists() {
            let now = conversion.source.clone();
            old.remember_until_own_change(&conversion.paths.replacement, Some(&now));
        }
        let none = CancellationToken::new();
        finish_interrupted_move(&conversion.file, &none)
            .await
            .expect(&case);
        assert!(conversion.in_scratch(".plurx-move.").is_empty(), "{case}");
        let outcome = conversion.take_over().await.expect(&case);
        conversion.finish(true, outcome, &case).await;
    }
    assert!(opened_a_gone_name >= 3, "{opened_a_gone_name}");
}

/// Another node ended the conversion within the time that this client's folders
/// show, so every name that is gone still opens here. None of them may count.
#[tokio::test]
async fn a_name_that_is_gone_but_still_opens_holds_no_row() {
    let conversion = Conversion::new(true).await;
    let by_links = conversion.by_links();
    let old = &by_links.filesystem;
    conversion.publish().await.expect("published");
    for (name, now) in [
        (
            &conversion.paths.staged_original,
            &conversion.paths.retained_original,
        ),
        (&conversion.paths.replacement, &conversion.source),
    ] {
        assert!(!name.exists());
        old.remember_until_own_change(name, Some(now));
    }
    let outcome = conversion.recover().await.expect("not held");
    conversion
        .finish(true, outcome, "names that are gone")
        .await;

    let scratch = &conversion.paths.directory;
    assert!(!scratch.exists());
    old.remember_until_own_change(scratch, Some(&conversion.source));
    assert_eq!(path_entry_exists(scratch).await, Ok(false));
    remove_failed_scratch(&conversion.file, &CancellationToken::new())
        .await
        .expect("nothing is left to remove");
}

/// If a folder cannot be asked, a held row still says where the original was,
/// and that this is not certain.
#[tokio::test]
async fn a_held_row_names_the_original_in_a_folder_that_cannot_be_asked() {
    let conversion = Conversion::new(true).await;
    let by_links = conversion.by_links();
    let loss = CancellationToken::new();
    // The film is staged, and nothing is in its place.
    by_links.filesystem.stop_after(6, &loss);
    let _ = conversion.publish_until(&loss).await;
    assert!(by_links.filesystem.take_over());
    assert!(!conversion.source.exists());
    for renewals in 0..2 {
        by_links
            .filesystem
            .lose_answer("renewal", renewals, libc::EACCES);
        let held = held_original(&conversion.file)
            .await
            .expect("asked")
            .expect("known");
        // The first name is found by the first listing.
        assert_eq!(held.is_certain, renewals > 0);
        assert_eq!(
            std::fs::read(&held.path).expect("there"),
            conversion.original
        );
        let text = held.to_string();
        assert_eq!(
            text.contains("could not be checked now"),
            renewals == 0,
            "{text}"
        );
        assert!(text.contains(held.path.to_str().expect("UTF-8")), "{text}");
    }
    by_links.filesystem.forget();
    by_links.filesystem.lose_answer("renewal", 0, libc::EACCES);
    let aside = original_only_aside(&conversion.file).await.expect("known");
    assert!(!aside.is_certain);
    assert_eq!(
        std::fs::read(&aside.path).expect("there"),
        conversion.original
    );

    // At its own path it is not aside, whatever cannot be asked.
    std::fs::rename(&conversion.paths.staged_original, &conversion.source).expect("back");
    by_links.filesystem.lose_answer("renewal", 0, libc::EACCES);
    assert_eq!(original_only_aside(&conversion.file).await, None);
}

/// Another node lists the folder while this one is changing it, and takes its
/// file for a leftover.
#[tokio::test]
async fn two_nodes_can_read_a_folder_afresh_at_once() {
    let conversion = Conversion::new(true).await;
    let by_links = conversion.by_links();
    let folder = std::fs::File::open(&conversion.root).expect("folder");
    let renewals = |folder: &Path| {
        std::fs::read_dir(folder)
            .expect("folder")
            .filter(|entry| {
                let name = entry.as_ref().expect("entry").file_name();
                name.to_string_lossy().starts_with(".plurx-renewal-")
            })
            .count()
    };
    let (other, root) = (folder.try_clone().expect("folder"), conversion.root.clone());
    let (done, happened) = std::sync::mpsc::channel();
    by_links.filesystem.during_renewal(move || {
        assert_eq!(renewals(&root), 1);
        let names = link_move::lab::names(other.as_raw_fd()).expect("the other node");
        assert!(names.iter().any(|(name, _)| name == "movie.mkv"));
        assert_eq!(renewals(&root), 0);
        done.send(()).expect("told");
    });
    let names = link_move::lab::names(folder.as_raw_fd()).expect("this node");
    happened.try_recv().expect("in the middle");
    assert!(names.iter().any(|(name, _)| name == "movie.mkv"));
}

/// A working directory with a file that nobody here knows stays as it is.
#[tokio::test]
async fn nothing_is_removed_beside_an_unknown_file() {
    let conversion = Conversion::new(true).await;
    let by_links = conversion.by_links();
    let scratch = require_owned_scratch(&conversion.paths, &conversion.file, None)
        .await
        .expect("scratch");
    let parent = SecureDirectory::open(&conversion.root)
        .await
        .expect("folder");
    for name in ["BL_RPU.hevc", "RPU.bin", "somebody's notes"] {
        std::fs::write(conversion.paths.directory.join(name), b"bytes").expect("file");
    }
    let before = conversion.in_scratch("");
    let remove = || async {
        let loss = CancellationToken::new();
        link_move::remove_scratch_in_place(&parent, &conversion.paths, &scratch, &loss).await
    };
    let error = remove().await.expect_err("kept");
    assert!(error.contains("somebody's notes"), "{error}");
    assert_eq!(conversion.in_scratch(""), before);
    std::fs::remove_file(conversion.paths.directory.join("somebody's notes")).expect("gone");
    remove().await.expect("removed");
    assert!(!conversion.paths.directory.exists());
    drop(by_links);
}

/// A node died between the two halves of its change of a folder.
#[tokio::test]
async fn a_leftover_folder_change_holds_nothing_and_goes_away() {
    let conversion = Conversion::new(true).await;
    let _by_links = conversion.by_links();
    let name = format!(".plurx-renewal-{}", uuid::Uuid::new_v4());
    let leftovers = [&conversion.root, &conversion.paths.directory].map(|path| path.join(&name));
    for leftover in &leftovers {
        std::fs::write(leftover, b"").expect("leftover");
    }
    // Only what this code makes is its to delete: the exact name, and empty.
    let id = uuid::Uuid::new_v4();
    let foreign = [
        ".plurx-renewal-notes".to_owned(),
        format!(".plurx-renewal-{}", id.simple()),
        format!(
            ".plurx-renewal-{}",
            uuid::Uuid::new_v4().to_string().to_uppercase()
        ),
        format!(".plurx-renewal-{id}"),
        format!(".plurx-renewal-{}", uuid::Uuid::new_v4()),
    ]
    .map(|name| conversion.root.join(name));
    for empty in &foreign[..3] {
        std::fs::write(empty, b"").expect("foreign");
    }
    std::fs::write(&foreign[3], b"notes").expect("foreign");
    std::fs::create_dir(&foreign[4]).expect("foreign");
    let outcome = conversion.publish().await.expect("published");
    assert!(!leftovers.iter().any(|leftover| leftover.exists()));
    for foreign in foreign {
        assert!(foreign.exists(), "{}", foreign.display());
        std::fs::remove_file(&foreign)
            .or_else(|_| std::fs::remove_dir(&foreign))
            .expect("foreign");
    }
    conversion.finish(true, outcome, "a leftover").await;
}

/// A parked name is deleted only if the server counts another link, and the
/// library has it under the film's or the original's name.
#[tokio::test]
async fn a_parked_original_is_deleted_only_beside_another_name_in_the_library() {
    for (case, elsewhere, listings) in [
        ("the last link", false, true),
        ("only linked from elsewhere", true, false),
    ] {
        let conversion = Conversion::new(true).await;
        let by_links = conversion.by_links();
        conversion.publish().await.expect("published");
        let retained = &conversion.paths.retained_original;
        let elsewhere_path = conversion.root.join("elsewhere");
        if elsewhere {
            std::fs::hard_link(retained, &elsewhere_path).expect("link");
        }
        std::fs::remove_file(retained).expect("removed by the user");
        let parked = |conversion: &Conversion| {
            let mut parked = conversion.originals();
            parked.retain(|path| path.starts_with(&conversion.paths.directory));
            parked
        };
        let one = parked(&conversion)[0].clone();
        for extra in &parked(&conversion)[1..] {
            std::fs::remove_file(extra).expect("only one is left");
        }
        by_links.filesystem.remember(retained, Some(&one), listings);
        let _ = cleanup_after_commit(&conversion.file, &CancellationToken::new()).await;
        assert_eq!(parked(&conversion), [one], "{case}");
        // The user wanted it gone: it stays here until somebody removes it.
        by_links.filesystem.forget();
        let _ = cleanup_after_commit(&conversion.file, &CancellationToken::new()).await;
        assert_eq!(parked(&conversion).len(), 1, "{case}");
        // Nor does a node delete it that has exclusive renames.
        drop(by_links);
        let _ = cleanup_after_commit(&conversion.file, &CancellationToken::new()).await;
        assert_eq!(parked(&conversion).len(), 1, "{case}");
    }
}

/// The user puts a new film at the path after the original got its second name.
/// Whatever the cache still says of the path, the new film stays there.
#[tokio::test]
async fn a_film_put_there_during_a_move_by_links_is_put_back() {
    for case in ["old until its own change", "old for good", "after the look"] {
        let conversion = Conversion::new(true).await;
        let by_links = conversion.by_links();
        let staged = &conversion.paths.staged_original;
        let replace = {
            let source = conversion.source.clone();
            move || {
                std::fs::remove_file(&source).expect("removed");
                std::fs::write(&source, b"a new film").expect("new film");
            }
        };
        let result = if case == "after the look" {
            by_links.filesystem.meanwhile(2, replace);
            conversion.publish().await.map(|_| ())
        } else {
            let loss = CancellationToken::new();
            // The film has its second name, and still its first.
            by_links.filesystem.stop_after(1, &loss);
            let _ = conversion.publish_until(&loss).await;
            assert!(by_links.filesystem.take_over());
            assert_eq!(conversion.originals().len(), 2);
            replace();
            if case == "old for good" {
                by_links
                    .filesystem
                    .remember(&conversion.source, Some(staged), false);
            } else {
                by_links
                    .filesystem
                    .remember_until_own_change(&conversion.source, Some(staged));
            }
            finish_interrupted_move(&conversion.file, &CancellationToken::new()).await
        };
        match (case, result) {
            ("old until its own change", result) => result.expect("the listing says it"),
            ("old for good", Err(error)) => {
                assert!(
                    error.contains("does not lead to the listed file"),
                    "{error}"
                );
            }
            (_, Err(error)) => assert!(error.contains("put back"), "{error}"),
            (_, Ok(())) => panic!("{case}: went on"),
        }
        let film = std::fs::read(&conversion.source).expect("film");
        assert_eq!(film, b"a new film", "{case}");
        let kept = std::fs::read(staged).expect("staged");
        assert_eq!(kept, conversion.original, "{case}");
    }
}

/// Two names of one film are a move only if a move was recorded.
#[tokio::test]
async fn equal_inodes_without_a_record_are_left_alone() {
    let conversion = Conversion::new(true).await;
    let _by_links = conversion.by_links();
    std::fs::hard_link(&conversion.source, &conversion.paths.staged_original).expect("link");
    finish_interrupted_move(&conversion.file, &CancellationToken::new())
        .await
        .expect("nothing to finish");
    assert_eq!(conversion.originals().len(), 2);
    cleanup_after_failure(&conversion.file, &CancellationToken::new()).await;
    assert_eq!(conversion.originals().len(), 2);
}

fn inode(path: &Path) -> u64 {
    std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(path).expect("metadata"))
}

/// A node stands still at any step, for longer than its lease, while another
/// one publishes, with or without its cleanup. Then the first goes on, for a
/// moment perhaps without having heard of its loss, and may die right then.
#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_wakes_up_after_another_took_over_hides_no_film() {
    let cases = [
        (false, false, true),
        (false, true, false),
        (true, false, false),
    ];
    let cases = cases.map(|(cleaned, dies, aware)| async move {
        for step in 0.. {
            let case = format!("step {step}, cleaned {cleaned}, dies {dies}, aware {aware}");
            let conversion = Arc::new(Conversion::new(true).await);
            let by_links = Arc::new(conversion.by_links());
            let loss = CancellationToken::new();
            let runtime = tokio::runtime::Handle::current();
            by_links.filesystem.meanwhile(step, {
                let (conversion, by_links) = (Arc::clone(&conversion), Arc::clone(&by_links));
                let (case, loss) = (case.clone(), loss.clone());
                move || {
                    runtime.block_on(async {
                        conversion.take_over().await.expect(&case);
                        if cleaned {
                            conversion.assert_published(&case).await;
                        }
                    });
                    if dies {
                        // This step still ends well.
                        by_links.filesystem.stop_after(1, &loss);
                    }
                    if aware {
                        loss.cancel();
                    }
                }
            });
            let _ = conversion.publish_until(&loss).await;
            if !by_links.filesystem.happened() {
                assert!(step >= 15, "{case}");
                break;
            }
            by_links.filesystem.take_over();
            assert!(!conversion.originals().is_empty(), "{case}");
            if !aware {
                // It may have begun a rollback, as on any other filesystem.
                let _ = conversion.take_over().await;
                let film = std::fs::read(&conversion.source).expect(&case);
                if film == conversion.original {
                    cleanup_after_failure(&conversion.file, &CancellationToken::new()).await;
                    assert_eq!(conversion.folder(), ["movie.mkv"], "{case}");
                    continue;
                }
            }
            conversion.assert_published(&case).await;
        }
    });
    futures_util::future::join_all(cases).await;
}

/// A node stands still between its link and its park. When it goes on, the film
/// at the old name is not its own any more, or it is its own again, because the
/// other node only put it back. It dies once it has parked it; in the last case,
/// stopped in the moment that nothing can guard, once it has put it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_node_takes_no_film_from_its_path_after_another_took_over() {
    for case in ["published, unaware", "put back, aware", "put back, unaware"] {
        let published = case.starts_with("published");
        let conversion = Arc::new(Conversion::new(true).await);
        let by_links = Arc::new(conversion.by_links());
        let loss = CancellationToken::new();
        let runtime = tokio::runtime::Handle::current();
        let step = if case == "put back, unaware" { 2 } else { 1 };
        by_links.filesystem.meanwhile(step, {
            let (conversion, by_links) = (Arc::clone(&conversion), Arc::clone(&by_links));
            let loss = loss.clone();
            move || {
                runtime.block_on(async {
                    let other = CancellationToken::new();
                    finish_interrupted_move(&conversion.file, &other)
                        .await
                        .expect(case);
                    if published {
                        // The original still has the name that the first gave it.
                        by_links.filesystem.stop_after(6, &other);
                        conversion.publish_until(&other).await.expect_err(case);
                        assert!(by_links.filesystem.take_over(), "{case}");
                        return;
                    }
                    return_unpublished_original(&conversion.file, OTHER_NODE, &other)
                        .await
                        .expect(case);
                });
                by_links.filesystem.stop_after(2, &loss);
                if case == "put back, aware" {
                    loss.cancel();
                }
            }
        });
        conversion.publish_until(&loss).await.expect_err(case);
        assert!(by_links.filesystem.happened(), "{case}");
        by_links.filesystem.take_over();
        let film = std::fs::read(&conversion.source).expect(case);
        let expected = if published {
            &conversion.replacement
        } else {
            &conversion.original
        };
        assert!(film == *expected, "{case}");
        let outcome = conversion.take_over().await.expect(case);
        conversion.finish(true, outcome, case).await;
    }
}

/// It dies between taking the published film and putting it back. Every later
/// cleanup of the row, unfinished, committed or failed, puts it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_film_that_only_has_a_parked_name_is_put_back() {
    for visitor in ["next pass", "committed row", "failed row"] {
        let conversion = Arc::new(Conversion::new(true).await);
        let by_links = Arc::new(conversion.by_links());
        let loss = CancellationToken::new();
        let runtime = tokio::runtime::Handle::current();
        // It has just looked at the old name for the last time.
        by_links.filesystem.meanwhile(2, {
            let (conversion, by_links) = (Arc::clone(&conversion), Arc::clone(&by_links));
            let loss = loss.clone();
            move || {
                runtime.block_on(conversion.take_over()).expect(visitor);
                by_links.filesystem.stop_after(1, &loss);
            }
        });
        let _ = conversion.publish_until(&loss).await;
        assert!(by_links.filesystem.take_over(), "{visitor}");
        assert!(!conversion.source.exists(), "{visitor}: taken");
        // Its client only hides a deleted name while somebody has it open.
        let hidden = conversion.paths.directory.join(".nfs0001");
        for parked in conversion.in_scratch(".plurx-parked-film-") {
            if std::fs::read(&parked).expect("parked") == conversion.replacement {
                std::fs::hard_link(parked, &hidden).expect("hidden");
            }
        }
        let none = CancellationToken::new();
        match visitor {
            "next pass" => finish_interrupted_move(&conversion.file, &none)
                .await
                .expect(visitor),

            "committed row" => {
                let _ = cleanup_after_commit(&conversion.file, &none).await;
            }
            _ => cleanup_after_failure(&conversion.file, &none).await,
        }
        assert!(conversion.source.exists(), "{visitor}: put back");
        std::fs::remove_file(hidden).expect("closed");
        conversion.assert_published(visitor).await;
    }
}

/// A node that wakes up clears the record of its own move, not of the one
/// that another node is in the middle of.
#[tokio::test(flavor = "multi_thread")]
async fn a_node_clears_only_its_own_record() {
    let conversion = Arc::new(Conversion::new(true).await);
    let by_links = Arc::new(conversion.by_links());
    let loss = CancellationToken::new();
    let runtime = tokio::runtime::Handle::current();
    by_links.filesystem.meanwhile(0, {
        let (conversion, by_links) = (Arc::clone(&conversion), Arc::clone(&by_links));
        let loss = loss.clone();
        move || {
            runtime.block_on(async {
                let other = CancellationToken::new();
                finish_interrupted_move(&conversion.file, &other)
                    .await
                    .expect("finished");
                return_unpublished_original(&conversion.file, OTHER_NODE, &other)
                    .await
                    .expect("returned");
                by_links.filesystem.stop_after(1, &other);
                conversion.publish_until(&other).await.expect_err("stopped");
                assert!(by_links.filesystem.take_over());
            });
            loss.cancel();
        }
    });
    conversion.publish_until(&loss).await.expect_err("lost");
    assert_eq!(conversion.in_scratch(".plurx-move.").len(), 1);
    let outcome = conversion.take_over().await.expect("published");
    conversion.finish(true, outcome, "afterwards").await;
}

/// The row of a film that was put back is held, and the user deletes the film.
/// No later pass brings it back, wherever the publication had stopped.
#[tokio::test]
async fn a_film_that_its_user_deleted_stays_deleted() {
    let mut deleted = 0;
    for step in 0.. {
        let conversion = Conversion::new(true).await;
        let by_links = conversion.by_links();
        let loss = CancellationToken::new();
        by_links.filesystem.stop_after(step, &loss);
        let _ = conversion.publish_until(&loss).await;
        assert!(by_links.filesystem.take_over());
        let case = format!("stopped at step {step}");
        let none = CancellationToken::new();
        finish_interrupted_move(&conversion.file, &none)
            .await
            .expect(&case);
        return_unpublished_original(&conversion.file, OTHER_NODE, &none)
            .await
            .expect(&case);
        if std::fs::read(&conversion.source).expect("film") != conversion.original {
            break;
        }
        std::fs::remove_file(&conversion.source).expect("deleted by the user");
        let kept = !conversion.originals().is_empty();
        for _ in 0..3 {
            let _ = conversion.take_over().await;
            assert!(!conversion.source.exists(), "{case}: next pass");
        }
        cleanup_after_failure(&conversion.file, &none).await;
        assert!(!conversion.source.exists(), "{case}: ended");
        let known = original_only_aside(&conversion.file).await;
        assert_eq!(known.is_some(), kept, "{case}");
        if let Some(known) = known {
            deleted += 1;
            assert!(known.is_certain, "{case}");
            assert_eq!(
                std::fs::read(&known.path).expect("kept"),
                conversion.original
            );
            assert_eq!(held_original(&conversion.file).await, Ok(Some(known)));
        }
    }
    assert!(deleted >= 5, "{deleted}");
}

/// The same after the commit, before the cleanup has run.
#[tokio::test]
async fn a_committed_film_that_its_user_deleted_stays_deleted() {
    for both in [false, true] {
        let conversion = Conversion::new(true).await;
        let _by_links = conversion.by_links();
        conversion.publish().await.expect("published");
        conversion.finalize().await.expect("finalized");
        let retained = &conversion.paths.retained_original;
        std::fs::remove_file(&conversion.source).expect("deleted by the user");
        if both {
            std::fs::remove_file(retained).expect("deleted by the user");
        }
        for _ in 0..3 {
            let _ = cleanup_after_commit(&conversion.file, &CancellationToken::new()).await;
            assert!(!conversion.source.exists(), "{both}");
            assert_eq!(retained.exists(), !both);
            assert!(!conversion.originals().is_empty(), "{both}");
        }
        let known = original_only_aside(&conversion.file).await;
        assert_eq!(known.is_some(), both);
    }
}

/// Another node has settled the name since this one's listing, and then the
/// user deleted the film.
#[tokio::test]
async fn an_outdated_listing_brings_no_deleted_film_back() {
    let conversion = Conversion::new(true).await;
    let by_links = conversion.by_links();
    let loss = CancellationToken::new();
    by_links.filesystem.stop_after(5, &loss);
    let _ = conversion.publish_until(&loss).await;
    assert!(by_links.filesystem.take_over());
    let none = CancellationToken::new();
    return_unpublished_original(&conversion.file, OTHER_NODE, &none)
        .await
        .expect("returned");
    let settled = conversion.in_scratch(".plurx-settled-film-").pop();
    let settled = settled.expect("settled");
    let parked = settled.to_str().expect("path").replace("settled", "parked");
    std::fs::remove_file(&conversion.source).expect("deleted by the user");
    by_links
        .filesystem
        .remember(Path::new(&parked), Some(&settled), true);
    finish_interrupted_move(&conversion.file, &none)
        .await
        .expect_err("it cannot tell");
    assert!(!conversion.source.exists());
    by_links.filesystem.forget();
    finish_interrupted_move(&conversion.file, &none)
        .await
        .expect("nothing to do");
    assert!(!conversion.source.exists());
}

/// A waking node takes the film that another has put back, and its cache still
/// shows the film's other name. That is no reason to settle what it took, also
/// if the user has linked the film to somewhere else.
#[tokio::test(flavor = "multi_thread")]
async fn an_outdated_name_settles_no_film() {
    for linked_elsewhere in [false, true] {
        let conversion = Arc::new(Conversion::new(true).await);
        let elsewhere = conversion.root.join("elsewhere");
        if linked_elsewhere {
            std::fs::hard_link(&conversion.source, &elsewhere).expect("link");
        }
        let by_links = Arc::new(conversion.by_links());
        let loss = CancellationToken::new();
        let runtime = tokio::runtime::Handle::current();
        by_links.filesystem.meanwhile(2, {
            let (conversion, by_links) = (Arc::clone(&conversion), Arc::clone(&by_links));
            let loss = loss.clone();
            move || {
                runtime.block_on(async {
                    let other = CancellationToken::new();
                    finish_interrupted_move(&conversion.file, &other)
                        .await
                        .expect("finished");
                    return_unpublished_original(&conversion.file, OTHER_NODE, &other)
                        .await
                        .expect("returned");
                });
                let settled = conversion.in_scratch(".plurx-settled-").pop();
                let staged = &conversion.paths.staged_original;
                by_links.filesystem.remember(
                    staged,
                    Some(&settled.expect("settled")),
                    !linked_elsewhere,
                );
                by_links.filesystem.stop_after(2, &loss);
            }
        });
        conversion.publish_until(&loss).await.expect_err("stopped");
        assert!(by_links.filesystem.take_over());
        by_links.filesystem.forget();
        // Where the listing is right, the film was put back before the stop.
        assert_eq!(conversion.source.exists(), linked_elsewhere, "taken");
        let _ = std::fs::remove_file(elsewhere);
        let outcome = conversion.take_over().await.expect("published");
        conversion.finish(true, outcome, "put back").await;
    }
}

/// Two nodes put the same film back at once, or one dies while it does.
#[tokio::test(flavor = "multi_thread")]
async fn a_film_is_put_back_once() {
    for (step, dies) in [(0, false), (1, false), (0, true), (1, true)] {
        let case = format!("step {step}, dies {dies}");
        let conversion = Arc::new(Conversion::new(true).await);
        let by_links = Arc::new(conversion.by_links());
        conversion.publish().await.expect(&case);
        // As a waking node leaves it, if it dies there.
        let parked = conversion.paths.directory.join(".plurx-parked-film-taken");
        std::fs::rename(&conversion.source, &parked).expect("taken");
        let loss = CancellationToken::new();
        if dies {
            by_links.filesystem.stop_after(step, &loss);
        } else {
            let runtime = tokio::runtime::Handle::current();
            let conversion = Arc::clone(&conversion);
            by_links.filesystem.meanwhile(step, move || {
                let none = CancellationToken::new();
                runtime
                    .block_on(finish_interrupted_move(&conversion.file, &none))
                    .expect("put back");
            });
        }
        let _ = finish_interrupted_move(&conversion.file, &loss).await;
        assert_eq!(by_links.filesystem.take_over(), dies, "{case}");
        assert!(by_links.filesystem.happened(), "{case}");
        finish_interrupted_move(&conversion.file, &CancellationToken::new())
            .await
            .expect(&case);
        assert!(conversion.in_scratch(".plurx-parked-").is_empty(), "{case}");
        conversion.assert_published(&case).await;
    }
}

/// Neither film of a committed row has a name but a parked one, and both were
/// taken from the film's path. The converted one belongs there.
#[tokio::test]
async fn a_committed_row_gets_its_converted_film_back() {
    for names in [["a", "b"], ["b", "a"]] {
        let conversion = Conversion::new(true).await;
        let _by_links = conversion.by_links();
        conversion.publish().await.expect("published");
        conversion.finalize().await.expect("finalized");
        for settled in conversion.in_scratch(".plurx-settled-") {
            std::fs::remove_file(settled).expect("removed");
        }
        for (film, name) in [&conversion.source, &conversion.paths.retained_original]
            .into_iter()
            .zip(names)
        {
            let parked = format!(".plurx-parked-film-{name}");
            std::fs::rename(film, conversion.paths.directory.join(parked)).expect("taken");
        }
        conversion.assert_published("put back").await;
    }
}

/// A node that wakes up after the commit can take the converted film into the
/// scratch. Nothing puts it back, as a user may have deleted it, but it is kept.
#[tokio::test]
async fn a_converted_film_taken_after_the_commit_is_kept_in_the_scratch() {
    let conversion = Conversion::new(true).await;
    let _by_links = conversion.by_links();
    conversion.publish().await.expect("published");
    conversion.finalize().await.expect("finalized");
    let folder = SecureDirectory::open(&conversion.root).await;
    let scratch = SecureDirectory::open(&conversion.paths.directory).await;
    let (folder, scratch) = (folder.expect("folder"), scratch.expect("scratch"));
    let film = child_identity(&folder, "movie.mkv").await.expect("film");
    let (name, loss) = ("replacement.mkv", CancellationToken::new());
    rename_expected_noreplace_between(&folder, "movie.mkv", &film, &scratch, name, &loss)
        .await
        .expect("moved")
        .expect("taken");
    for _ in 0..3 {
        let _ = cleanup_after_commit(&conversion.file, &loss).await;
        assert!(!conversion.source.exists());
        let kept = std::fs::read(&conversion.paths.replacement).expect("kept");
        assert_eq!(kept, conversion.replacement);
    }
}

/// The original has only two parked names left, and both cleaners still see it
/// in the library. Each is about to delete a different one.
#[tokio::test(flavor = "multi_thread")]
async fn two_cleaners_never_delete_the_last_two_names() {
    for hidden in [0, 1] {
        let conversion = Arc::new(Conversion::new(true).await);
        let by_links = Arc::new(conversion.by_links());
        conversion.publish().await.expect("published");
        let mut parked = conversion.in_scratch(".plurx-settled-");
        parked.retain(|path| {
            let original = std::fs::read(path).expect("parked") == conversion.original;
            if !original {
                std::fs::remove_file(path).expect("only the original's stay");
            }
            original
        });
        assert_eq!(parked.len(), 2);
        let retained = conversion.paths.retained_original.clone();
        std::fs::remove_file(&retained).expect("removed by the user");
        by_links
            .filesystem
            .remember(&retained, Some(&parked[0]), true);
        let runtime = tokio::runtime::Handle::current();
        by_links.filesystem.meanwhile(0, {
            let (conversion, by_links) = (Arc::clone(&conversion), Arc::clone(&by_links));
            let hidden = parked[hidden].clone();
            move || {
                // The other does not find this one by its name.
                by_links.filesystem.remember(&hidden, None, false);
                let none = CancellationToken::new();
                let _ = runtime.block_on(cleanup_after_commit(&conversion.file, &none));
            }
        });
        let none = CancellationToken::new();
        let _ = cleanup_after_commit(&conversion.file, &none).await;
        assert!(!conversion.originals().is_empty(), "{hidden}");
    }
}

/// The server is asked for the number of links, but its answer is old.
#[tokio::test]
async fn a_wrong_link_count_costs_no_original() {
    let cases = [1, 9].map(|links| async move {
        for step in 0.. {
            let case = format!("{links} links, step {step}");
            let conversion = Conversion::new(true).await;
            let by_links = conversion.by_links();
            let original = inode(&conversion.source);
            let loss = CancellationToken::new();
            by_links.filesystem.stop_after(step, &loss);
            let _ = conversion.publish_until(&loss).await;
            let stopped = by_links.filesystem.take_over();
            by_links.filesystem.miscount(original, links);
            let _ = conversion.take_over().await;
            assert!(!conversion.originals().is_empty(), "{case}: finished");
            cleanup_after_failure(&conversion.file, &CancellationToken::new()).await;
            let _ = cleanup_after_commit(&conversion.file, &CancellationToken::new()).await;
            assert!(!conversion.originals().is_empty(), "{case}: cleaned");
            if !stopped {
                break;
            }
        }
    });
    futures_util::future::join_all(cases).await;

    // Only parked names are left, and the count promises others.
    let conversion = Conversion::new(true).await;
    let by_links = conversion.by_links();
    conversion.publish().await.expect("published");
    let retained = &conversion.paths.retained_original;
    by_links.filesystem.miscount(inode(retained), 9);
    std::fs::remove_file(retained).expect("removed by the user");
    let _ = cleanup_after_commit(&conversion.file, &CancellationToken::new()).await;
    assert!(!conversion.originals().is_empty(), "only parked");
}

/// The new name was there already, and the count shows no new link. Without
/// the record nothing would ever choose between the two names.
#[tokio::test]
async fn a_move_without_proof_of_its_link_stays_recorded() {
    let conversion = Conversion::new(true).await;
    let by_links = conversion.by_links();
    let staged = conversion.paths.staged_original.clone();
    by_links.filesystem.miscount(inode(&conversion.source), 1);
    by_links.filesystem.meanwhile(0, {
        let source = conversion.source.clone();
        move || std::fs::hard_link(source, staged).expect("link")
    });
    conversion.publish().await.expect_err("unconfirmed");
    by_links.filesystem.forget();
    let outcome = conversion.take_over().await.expect("published");
    conversion.finish(true, outcome, "afterwards").await;
}

/// The server did what it was asked, and the client reports a failure, or
/// repeats the request and finds it done.
#[tokio::test]
async fn an_answer_that_got_lost_costs_no_film() {
    for (operation, error) in [
        ("link", libc::EIO),
        ("link", libc::EEXIST),
        ("rename", libc::EIO),
        ("rename", libc::ENOENT),
        ("renewal", libc::EACCES),
    ] {
        for after in 0.. {
            let case = format!("{operation} {after}, error {error}");
            let conversion = Conversion::new(true).await;
            let by_links = conversion.by_links();
            by_links.filesystem.lose_answer(operation, after, error);
            let published = conversion.publish().await;
            assert!(!conversion.originals().is_empty(), "{case}");
            let lost = by_links.filesystem.answer_was_lost();
            if operation == "rename" && lost {
                assert!(published.is_ok(), "{case}: the new listing shows it");
                assert!(conversion.in_scratch(".plurx-move.").is_empty(), "{case}");
            }
            if operation == "renewal" && lost {
                let is_published = matches!(published, Ok(PublicationOutcome::Published(_)));
                assert!(!is_published, "{case}: went on by an old listing");
            }
            by_links.filesystem.forget();
            let outcome = match published {
                Ok(outcome) => outcome,
                Err(_) => conversion.take_over().await.expect(&case),
            };
            if matches!(outcome, PublicationOutcome::SafelyRolledBack { .. }) {
                cleanup_after_failure(&conversion.file, &CancellationToken::new()).await;
                let film = std::fs::read(&conversion.source).expect(&case);
                assert_eq!(film, conversion.original, "{case}");
                assert_eq!(conversion.folder(), ["movie.mkv"], "{case}");
            } else {
                conversion.finish(true, outcome, &case).await;
            }
            if !lost {
                assert!(after >= 3, "{case}");
                break;
            }
        }
    }
}

/// A user's newer film is taken in the one moment that nothing can guard, and
/// belongs to somebody whose files this one may not link.
#[tokio::test]
async fn nothing_is_published_while_a_newer_film_cannot_be_put_back() {
    let conversion = Conversion::new(true).await;
    let by_links = conversion.by_links();
    by_links.filesystem.refuse_link(&conversion.source);
    by_links.filesystem.meanwhile(2, {
        let source = conversion.source.clone();
        move || {
            std::fs::remove_file(&source).expect("removed");
            std::fs::write(&source, b"a new film").expect("new film");
        }
    });
    let none = CancellationToken::new();
    let error = conversion.publish().await.expect_err("held");
    let parked = conversion.in_scratch(".plurx-parked-film-").pop();
    let parked = parked.expect("the newer film");
    assert_eq!(std::fs::read(&parked).expect("newer"), b"a new film");
    for _ in 0..2 {
        let held = finish_interrupted_move(&conversion.file, &none)
            .await
            .expect_err("held");
        for error in [&error, &held] {
            assert!(error.contains(parked.to_str().expect("path")), "{error}");
        }
        assert!(!conversion.source.exists(), "nothing took its place");
        assert_eq!(conversion.originals().len(), 1);
    }
    by_links.filesystem.forget();
    finish_interrupted_move(&conversion.file, &none)
        .await
        .expect("put back");
    assert_eq!(
        std::fs::read(&conversion.source).expect("film"),
        b"a new film"
    );
}

/// The way through the working directory is only for moves by links.
#[tokio::test]
async fn an_ordinary_rollback_never_hides_a_kept_original() {
    let conversion = Conversion::new(true).await;
    conversion.publish().await.expect("published");
    let _refused = RefusedExclusiveRenames::between(
        conversion.source.parent().expect("folder"),
        Some("movie.mkv.p7.orig"),
        Some("source.p7.original"),
    );
    let mut context = publication_context(&conversion.paths, &conversion.file, conversion.bytes)
        .await
        .expect("context");
    let reason = "its check failed".to_owned();
    let loss = CancellationToken::new();
    rollback_published(&conversion.file, &mut context, &loss, reason)
        .await
        .expect("rolled back");
    assert_eq!(
        std::fs::read(&conversion.source).expect("film"),
        conversion.original
    );
}
