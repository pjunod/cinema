//! Films whose rows are deleted while their conversion has them.
use super::*;

/// How the rows go.
#[derive(Clone, Copy, Debug)]
enum Gone {
    WithTheLibrary,
    ByAScan,
}

impl VerifiedDvConversion {
    async fn rows_go(&self, how: Gone) {
        match how {
            Gone::WithTheLibrary => assert!(self
                .store
                .delete_library(self.library)
                .await
                .expect("library removed")),
            Gone::ByAScan => {
                // A scan leaves a running or verified conversion's film alone,
                // and an empty library too.
                self.requeue().await;
                std::fs::write(self.media.path().join("second.mkv"), b"another film")
                    .expect("second film");
                let library = self.store.get_library(self.library).await;
                let library = library.expect("read library").expect("library");
                scan::scan_library(self.store.as_ref(), &library)
                    .await
                    .expect("scan");
            }
        }
    }

    async fn lost(&self) -> Vec<plurx_core::store::DvLostConversion> {
        self.store
            .dv_lost_conversions((0, ""), i64::MAX, false)
            .await
            .expect("lost conversions")
    }

    /// The only record, which could not be settled.
    async fn trouble(&self) -> String {
        let [lost] = &self.lost().await[..] else {
            panic!("one record");
        };
        lost.problem.clone().expect("problem")
    }

    /// Wherever the library's folder has these bytes under a name of their own.
    fn has(&self, film: &[u8]) -> bool {
        [self.media.path().to_path_buf(), self.scratch()]
            .iter()
            .flat_map(|folder| std::fs::read_dir(folder).into_iter().flatten())
            .map(|entry| entry.expect("entry").path())
            .any(|path| path.is_file() && std::fs::read(&path).expect("read") == film)
    }

    /// The film was staged when its worker died, and its library is removed.
    async fn staged_and_lost() -> Self {
        let conversion = Self::new(true).await;
        conversion.stage();
        conversion.rows_go(Gone::WithTheLibrary).await;
        conversion
    }

    fn stage(&self) {
        std::fs::rename(&self.file.path, self.scratch().join("source.p7.original"))
            .expect("staged");
        self.change_manifest(|manifest| {
            manifest["staged"] = true.into();
        });
    }

    #[track_caller]
    fn assert_is_back(&self, case: &str) {
        let film = self.film().expect(case);
        assert!(film == self.original, "another film is at the path {case}");
    }

    fn film(&self) -> Option<Vec<u8>> {
        std::fs::read(&self.file.path).ok()
    }
}

/// A worker dies at any step of a publication, and then the film's rows go.
/// The film is at its path afterwards, no original is lost, and nothing is
/// left without an owner.
#[tokio::test(flavor = "multi_thread")]
async fn a_dv_publication_that_stopped_anywhere_survives_the_deletion_of_its_rows() {
    let mut cases = Vec::new();
    for by_links in [true, false] {
        for how in [Gone::WithTheLibrary, Gone::ByAScan] {
            for keep_original in [true, false] {
                cases.push(tokio::spawn(async move {
                    let mut away = 0;
                    for step in 0.. {
                        let case =
                            format!("links {by_links}, {how:?}, keep {keep_original}, {step}");
                        let conversion = VerifiedDvConversion::new(keep_original).await;
                        if !keep_original && !by_links {
                            conversion.record_intent().await;
                        }
                        let folder = conversion.media.path();
                        let links = by_links.then(|| {
                            (
                                crate::dv_disk::LinkingFilesystem::below(folder),
                                crate::dv_disk::RefusedExclusiveRenames::below(folder),
                            )
                        });
                        let loss = CancellationToken::new();
                        let stopped = if let Some((links, _)) = &links {
                            links.stop_after(step, &loss);
                            // It keeps the original, whatever was chosen.
                            conversion.tick().await;
                            links.take_over()
                        } else {
                            let renames =
                                crate::dv_disk::StoppedRenames::below(folder, step, &loss);
                            conversion.publish_until(&loss).await;
                            renames.stopped()
                        };
                        let film = conversion.film();
                        away += usize::from(film.is_none());
                        if film.is_some() && matches!(how, Gone::ByAScan) {
                            // A scan finds it.
                            if !stopped {
                                break;
                            }
                            continue;
                        }
                        let is_committed =
                            conversion.row().await.state == DvConversionState::Committed;
                        conversion.rows_go(how).await;
                        for _ in 0..4 {
                            conversion.pass().await;
                        }

                        assert!(conversion.has(&conversion.original), "{case}: lost");
                        let now = conversion.film().unwrap_or_else(|| panic!("{case}: away"));
                        match film {
                            Some(film) => assert!(now == film, "{case}: replaced"),
                            None => assert!(now == conversion.original, "{case}"),
                        }
                        let lost = conversion.lost().await;
                        if now == conversion.original {
                            assert_eq!(lost, [], "{case}");
                            let guards = conversion.store.dv_recovery_guard_summary().await;
                            assert_eq!(guards.expect("guards").orphaned, 0, "{case}");
                            assert!(!conversion.scratch().exists(), "{case}");
                        } else if conversion.scratch().exists() && !is_committed {
                            // Published, with the original not yet beside it.
                            assert_eq!(lost.len(), 1, "{case}");
                            assert!(
                                conversion.trouble().await.contains("source.p7."),
                                "{case}: {lost:?}"
                            );
                        } else {
                            assert_eq!(lost, [], "{case}");
                            assert!(folder.join("movie.mkv.p7.orig").exists(), "{case}");
                        }
                        if !stopped {
                            break;
                        }
                    }
                    assert!(away > 0, "no stop left the film away from its path");
                }));
            }
        }
    }
    for case in cases {
        case.await.expect("case");
    }
}

/// Two nodes, one of which loses its lease to the other half-way.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn two_nodes_put_one_film_back() {
    for step in 0.. {
        let conversion = Arc::new(VerifiedDvConversion::new(true).await);
        let folder = conversion.media.path().to_path_buf();
        let links = crate::dv_disk::LinkingFilesystem::below(&folder);
        let _refused = crate::dv_disk::RefusedExclusiveRenames::below(&folder);
        conversion.stage();
        conversion.rows_go(Gone::WithTheLibrary).await;
        // The second one works through while the first one stands still.
        let runtime = tokio::runtime::Handle::current();
        let other = Arc::clone(&conversion);
        links.meanwhile(step, move || {
            runtime
                .block_on(other.settle(&CancellationToken::new()))
                .expect("settled by the other node");
        });
        let _ = conversion.settle(&CancellationToken::new()).await;
        let happened = links.happened();
        conversion.pass().await;
        conversion.assert_is_back(&format!("{step}"));
        assert!(!conversion.scratch().exists(), "{step}");
        assert_eq!(conversion.lost().await, [], "{step}");
        if !happened {
            assert!(step > 5, "{step}");
            break;
        }
    }
    // Both in their ordinary pass.
    let conversion = VerifiedDvConversion::staged_and_lost().await;
    let other = conversion.another_node();
    tokio::join!(conversion.tick(), async {
        Arc::clone(&other)
            .work_dv_disk_queue(dv_disk_capacity(&other))
            .await;
    });
    conversion.pass().await;
    conversion.assert_is_back("");
    assert_eq!(conversion.lost().await, []);
}

/// A node without its lease changes nothing more, and the next one ends it.
#[cfg(unix)]
#[tokio::test]
async fn a_lost_lease_stops_the_return_of_a_film_anywhere() {
    for step in 0.. {
        let conversion = VerifiedDvConversion::new(true).await;
        let folder = conversion.media.path();
        let links = crate::dv_disk::LinkingFilesystem::below(folder);
        let _refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
        conversion.stage();
        conversion.rows_go(Gone::WithTheLibrary).await;
        let loss = CancellationToken::new();
        links.stop_after(step, &loss);
        let settled = conversion.settle(&loss).await;
        let stopped = links.take_over();
        assert_eq!(settled.is_err(), stopped, "{step}: {settled:?}");
        assert!(conversion.has(&conversion.original), "{step}");
        assert_eq!(conversion.lost().await.len(), 1, "{step}");
        conversion.pass().await;
        conversion.assert_is_back(&format!("{step}"));
        assert!(!conversion.scratch().exists(), "{step}");
        assert_eq!(conversion.lost().await, [], "{step}");
        if !stopped {
            assert!(step > 5, "{step}");
            break;
        }
    }
    let conversion = VerifiedDvConversion::staged_and_lost().await;
    let loss = CancellationToken::new();
    loss.cancel();
    conversion.settle(&loss).await.expect_err("no lease");
    assert_eq!(conversion.film(), None);
}

#[tokio::test]
async fn a_film_that_took_a_lost_ones_place_is_never_replaced() {
    let conversion = VerifiedDvConversion::staged_and_lost().await;
    let new = b"the user's new film".to_vec();
    std::fs::write(&conversion.file.path, &new).expect("new film");
    for _ in 0..3 {
        conversion.pass().await;
    }
    assert_eq!(conversion.film().as_ref(), Some(&new));
    let staged = conversion.scratch().join("source.p7.original");
    assert_eq!(std::fs::read(&staged).expect("kept"), conversion.original);
    assert!(conversion.scratch().join("replacement.mkv").exists());
    let trouble = conversion.trouble().await;
    assert!(trouble.contains("source.p7.original"), "{trouble}");
    // A rest does not keep a film away once its path is free.
    std::fs::remove_file(&conversion.file.path).expect("moved away");
    conversion.pass().await;
    conversion.assert_is_back("");
    assert!(!conversion.scratch().exists());
    assert_eq!(conversion.lost().await, []);
}

/// An NFS client can keep a film at a path that its user has moved away. What
/// it does learn is that the film was changed, and that ends the rest.
#[cfg(unix)]
#[tokio::test]
async fn a_film_that_was_moved_ends_the_rest_of_the_one_it_hides() {
    let conversion = VerifiedDvConversion::staged_and_lost().await;
    std::fs::write(&conversion.file.path, b"the user's new film").expect("new film");
    let mut lost = conversion_record(conversion.file.id);
    lost.source_path = conversion.file.path.to_str().expect("path").to_owned();
    let before = crate::job_manager::lost_dv_revision(&lost).await;
    assert_eq!(crate::job_manager::lost_dv_revision(&lost).await, before);
    let aside = conversion.media.path().join("moved.mkv");
    // The clock of file times can stand still for some milliseconds.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    std::fs::rename(&conversion.file.path, &aside).expect("moved");
    std::fs::rename(&aside, &conversion.file.path).expect("as an old answer has it");
    let after = crate::job_manager::lost_dv_revision(&lost).await;
    assert!(after.1, "a film is still seen");
    assert_ne!(after, before);
}

/// A node that woke up late took the converted film from the path as well.
/// The path is the original's: the row that wanted the other one is gone.
#[cfg(unix)]
#[tokio::test]
async fn the_original_goes_back_and_not_the_converted_film() {
    let conversion = VerifiedDvConversion::staged_and_lost().await;
    let folder = conversion.media.path();
    let _links = crate::dv_disk::LinkingFilesystem::below(folder);
    let _refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
    let scratch = conversion.scratch();
    std::fs::rename(
        scratch.join("replacement.mkv"),
        scratch.join(".plurx-parked-film-a"),
    )
    .expect("taken");
    conversion.pass().await;
    conversion.assert_is_back("");
    assert!(!scratch.exists());
    assert_eq!(conversion.lost().await, []);
}

/// Something else has the original's name in the working directory.
#[tokio::test]
async fn only_the_recorded_film_is_put_back() {
    let conversion = VerifiedDvConversion::staged_and_lost().await;
    let staged = conversion.scratch().join("source.p7.original");
    std::fs::write(&staged, b"no film that is known").expect("changed");
    conversion.pass().await;
    assert_eq!(conversion.film(), None);
    assert!(staged.exists());
    let trouble = conversion.trouble().await;
    assert!(trouble.contains("source.p7.original"), "{trouble}");
}

/// A film that is known and has only to be moved is tried in every pass; one
/// that is not known has nothing to gain from being read again each minute.
#[cfg(unix)]
#[tokio::test]
async fn only_a_known_film_that_is_away_is_tried_without_a_rest() {
    let conversion = VerifiedDvConversion::staged_and_lost().await;
    let refused = crate::dv_disk::RefusedExclusiveRenames::below(conversion.media.path());
    for _ in 0..6 {
        conversion.pass().await;
    }
    assert_eq!(conversion.film(), None);
    drop(refused);
    conversion.pass().await;
    conversion.assert_is_back("known");

    let conversion = VerifiedDvConversion::staged_and_lost().await;
    let staged = conversion.scratch().join("source.p7.original");
    let mut damaged = conversion.original.clone();
    damaged[0] ^= 1;
    std::fs::write(&staged, &damaged).expect("damaged");
    for _ in 0..3 {
        conversion.pass().await;
    }
    std::fs::write(&staged, &conversion.original).expect("repaired");
    conversion.pass().await;
    assert_eq!(conversion.film(), None, "it rests");
    conversion.an_hour_passes();
    conversion.pass().await;
    conversion.assert_is_back("after the rest");
}

/// File ids are reused, so one can have more records than a page has rows.
#[tokio::test]
async fn a_film_is_found_among_many_records_of_its_file_id() {
    let conversion = VerifiedDvConversion::staged_and_lost().await;
    let media = crate::test_tempdir().expect("media");
    let library = conversion
        .store
        .create_library(&NewLibrary {
            name: "Others".into(),
            kind: LibraryKind::Movies,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library")
        .id;
    conversion
        .store
        .set_library_dv_conversion_mode(library, DvConversionMode::Manual)
        .await
        .expect("mode");
    // Their paths are before the film's and differ only in its last letter, or
    // are after it.
    let film = conversion.file.path.to_str().expect("path");
    let stem = film.strip_suffix('v').expect("suffix");
    let others = (0..70)
        .map(|n| format!("{stem}a{n}"))
        .chain([format!("{film}0")]);
    for other in others {
        let file = conversion
            .missing_film_at(library, std::path::Path::new(&other))
            .await;
        assert_eq!(file, conversion.file.id, "exercise the reuse");
        assert_eq!(
            conversion.store.delete_files(&[file]).await.expect("gone"),
            1
        );
    }
    let read = |path: String| {
        let store = Arc::clone(&conversion.store);
        let mut wanted = conversion_record(conversion.file.id);
        wanted.source_path = path;
        async move {
            crate::job_manager::lost_dv_conversion(store.as_ref(), &wanted)
                .await
                .expect("read")
                .map(|lost| lost.source_path)
        }
    };
    assert_eq!(read(film.to_owned()).await.as_deref(), Some(film));
    assert_eq!(read(format!("{stem}a7")).await, Some(format!("{stem}a7")));
    assert_eq!(read(format!("{stem}b")).await, None);
    assert_eq!(read(format!("{film}00")).await, None);
}

fn conversion_record(file_id: i64) -> plurx_core::store::DvLostConversion {
    plurx_core::store::DvLostConversion {
        file_id,
        source_path: String::new(),
        library_id: None,
        library_paths: Vec::new(),
        problem: None,
        is_live: false,
        has_guard: false,
    }
}

/// The database was restored with other paths after the film was staged.
#[tokio::test]
async fn a_film_is_put_back_under_its_new_mount() {
    for (film, is_back) in [("movie.mkv", true), ("another.mkv", false)] {
        let conversion = VerifiedDvConversion::new(true).await;
        conversion.stage();
        conversion.change_manifest(|manifest| {
            manifest["source_path"] = format!("/before/the/restore/{film}").into();
        });
        conversion.rows_go(Gone::WithTheLibrary).await;
        conversion.pass().await;
        assert_eq!(conversion.film().is_some(), is_back, "{film}");
        assert!(conversion.has(&conversion.original), "{film}");
        assert_eq!(conversion.lost().await.is_empty(), is_back, "{film}");
    }
}

/// The id of a deleted file is given to the next one.
#[tokio::test]
async fn a_reused_file_id_neither_loses_nor_mixes_films() {
    // Another film has the id: another path, and so another directory.
    let conversion = VerifiedDvConversion::staged_and_lost().await;
    let other = crate::test_tempdir().expect("media");
    let library = conversion
        .store
        .create_library(&NewLibrary {
            name: "Others".into(),
            kind: LibraryKind::Movies,
            paths: vec![other.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library")
        .id;
    conversion
        .store
        .set_library_dv_conversion_mode(library, DvConversionMode::Manual)
        .await
        .expect("mode");
    let reused = conversion.missing_film(library, other.path()).await;
    assert_eq!(reused, conversion.file.id, "exercise the reuse");
    conversion.pass().await;
    conversion.assert_is_back("");
    assert_eq!(conversion.lost().await, []);

    // The same path has it, and a conversion that goes on: its directory.
    let conversion = VerifiedDvConversion::new(true).await;
    conversion.rows_go(Gone::WithTheLibrary).await;
    let library = conversion
        .store
        .create_library(&NewLibrary {
            name: "Again".into(),
            kind: LibraryKind::Movies,
            paths: vec![conversion.media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library")
        .id;
    conversion
        .store
        .set_library_dv_conversion_mode(library, DvConversionMode::Manual)
        .await
        .expect("mode");
    let again = conversion
        .store
        .upsert_file(
            VerifiedDvConversion::item(conversion.store.as_ref(), library, "Again").await,
            conversion.file.path.to_str().expect("path"),
            conversion.file.size,
            conversion.file.mtime,
            &ProbeResult {
                container: Some("mkv".to_owned()),
                dolby_vision: conversion.file.dolby_vision,
                raw_json: Some("{}".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    assert_eq!(again, conversion.file.id, "exercise the reuse");
    conversion
        .store
        .queue_dv_conversion(again, 7)
        .await
        .expect("queued");
    let before = std::fs::read_dir(conversion.scratch())
        .expect("scratch")
        .count();
    conversion.settle_only().await;
    let after = std::fs::read_dir(conversion.scratch())
        .expect("scratch")
        .count();
    assert_eq!(before, after, "it belongs to the new row");
    let [lost] = &conversion.lost().await[..] else {
        panic!("one record");
    };
    assert!(lost.is_live);
    assert_eq!(lost.problem, None, "that is no trouble");
}

#[cfg(unix)]
#[tokio::test]
async fn a_film_that_its_user_deleted_stays_deleted() {
    // Neither film is in the working directory, nor was moved.
    let conversion = VerifiedDvConversion::new(true).await;
    std::fs::remove_file(&conversion.file.path).expect("deleted");
    conversion.rows_go(Gone::WithTheLibrary).await;
    conversion.pass().await;
    assert_eq!(conversion.film(), None);
    assert!(!conversion.scratch().exists());
    assert_eq!(conversion.lost().await, []);

    // The original has only a settled name left: it was seen in the library.
    let conversion = VerifiedDvConversion::new(true).await;
    let links = crate::dv_disk::LinkingFilesystem::below(conversion.media.path());
    let _refused = crate::dv_disk::RefusedExclusiveRenames::below(conversion.media.path());
    let settled = conversion.scratch().join(".plurx-settled-film-a");
    std::fs::rename(&conversion.file.path, &settled).expect("settled");
    conversion.rows_go(Gone::WithTheLibrary).await;
    conversion.pass().await;
    assert_eq!(conversion.film(), None);
    assert_eq!(std::fs::read(&settled).expect("kept"), conversion.original);
    assert!(!conversion.scratch().join("replacement.mkv").exists());
    assert_eq!(conversion.lost().await, []);
    drop(links);
}

/// An empty folder or one that cannot be read may only not be mounted.
#[cfg(unix)]
#[tokio::test]
async fn the_record_of_a_lost_film_waits_for_its_folder() {
    use std::os::unix::fs::PermissionsExt;
    let conversion = VerifiedDvConversion::staged_and_lost().await;
    let folder = conversion.media.path();
    let mode = |mode| {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).expect("mode")
    };
    mode(0o000);
    if std::fs::read_dir(folder).is_err() {
        conversion.pass().await;
        assert!(conversion.trouble().await.contains("ermission denied"));
    }
    mode(0o700);

    let unmounted = folder.with_extension("unmounted");
    std::fs::rename(folder, &unmounted).expect("unmounted");
    for mount_point in [false, true] {
        if mount_point {
            std::fs::create_dir(folder).expect("mount point");
        }
        conversion.pass().await;
        assert!(!conversion.trouble().await.is_empty(), "{mount_point}");
    }
    std::fs::remove_dir(folder).expect("mount point");
    std::fs::rename(&unmounted, folder).expect("mounted");
    conversion.pass().await;
    conversion.assert_is_back("");
    assert_eq!(conversion.lost().await, []);
}

/// A record ends when the film's folder is gone from a library that is there,
/// and not when the folder in the middle is another, empty mount point.
#[cfg(unix)]
#[tokio::test]
async fn the_record_of_a_film_whose_folder_is_gone_ends() {
    let media = crate::test_tempdir().expect("media");
    let root = media.path().canonicalize().expect("root");
    std::fs::create_dir(root.join("Film")).expect("folder");
    let lost = |id| crate::dv_disk::LostConversion {
        file_id: id,
        source_path: Box::leak(root.join("Film/movie.mkv").into_boxed_path()),
        library_paths: std::slice::from_ref(&root),
        is_live: false,
        has_guard: false,
        away: None,
    };
    let none = CancellationToken::new();
    crate::dv_disk::settle_lost_conversion(&lost(1), "node", &none)
        .await
        .expect_err("an empty folder");
    std::fs::remove_dir(root.join("Film")).expect("gone");
    crate::dv_disk::settle_lost_conversion(&lost(1), "node", &none)
        .await
        .expect_err("an empty library");
    std::fs::create_dir(root.join("Film")).expect("empty again");
    std::fs::write(root.join("first.mkv"), b"another film").expect("first film");
    let error = crate::dv_disk::settle_lost_conversion(&lost(1), "node", &none)
        .await
        .expect_err("an empty folder in a library that has films");
    assert!(error.why.contains("Film is empty"), "{error:?}");
    std::fs::remove_dir(root.join("Film")).expect("gone");
    std::fs::write(root.join("second.mkv"), b"another film").expect("second film");
    crate::dv_disk::settle_lost_conversion(&lost(1), "node", &none)
        .await
        .expect("gone for good");
}

impl VerifiedDvConversion {
    /// What a node does with the record, while it has the leases of `loss`.
    async fn settle(&self, loss: &CancellationToken) -> Result<(), String> {
        crate::dv_disk::settle_lost_conversion(
            &crate::dv_disk::LostConversion {
                file_id: self.file.id,
                source_path: &self.file.path,
                library_paths: &[self.media.path().to_path_buf()],
                is_live: false,
                has_guard: false,
                away: None,
            },
            "another node",
            loss,
        )
        .await
        .map_err(|left| left.why)
    }

    async fn settle_only(&self) {
        self.jobs.settle_lost_dv_conversions().await;
    }

    fn another_node(&self) -> Arc<JobManager> {
        Arc::new(
            JobManager::new(Arc::clone(&self.store), self._artwork.path().to_path_buf())
                .with_dv_disk_capabilities(crate::dv_disk::DvDiskCapabilities {
                    available: true,
                    ..Default::default()
                }),
        )
    }
}
