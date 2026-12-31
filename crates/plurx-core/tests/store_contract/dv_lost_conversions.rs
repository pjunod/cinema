//! What the deletion of a film leaves of its unfinished Dolby Vision conversion.
use super::*;
use plurx_core::store::DvLostConversion;

struct Films<'a> {
    store: &'a Arc<dyn Store>,
    root: String,
    library: i64,
}

impl<'a> Films<'a> {
    async fn new(store: &'a Arc<dyn Store>, name: &str) -> Self {
        let root = format!("/lost/{name}");
        let library = store
            .create_library(&NewLibrary {
                name: format!("Lost {name}"),
                kind: LibraryKind::Movies,
                paths: vec![PathBuf::from(&root), PathBuf::from("/lost/second")],
                anime: false,
            })
            .await
            .expect("library")
            .id;
        store
            .set_library_dv_conversion_mode(library, DvConversionMode::Manual)
            .await
            .expect("mode");
        Self {
            store,
            root,
            library,
        }
    }

    /// A film whose conversion got as far as `state`; its item and file.
    async fn film(&self, state: &str) -> (i64, i64) {
        let item = self
            .store
            .insert_item(&NewItem {
                library_id: self.library,
                kind: ItemKind::Movie,
                parent_id: None,
                title: format!("Lost {state}"),
                year: Some(2026),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file = self
            .store
            .upsert_file(
                item,
                &self.path(state),
                80_000,
                1,
                &ProbeResult {
                    container: Some("mkv".to_owned()),
                    dolby_vision: DolbyVisionFacts {
                        profile: Some(7),
                        level: Some(6),
                        bl_compat_id: Some(6),
                        el_present: Some(true),
                        rpu_present: Some(true),
                        in_band_only: false,
                    },
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        if state == "none" {
            return (item, file);
        }
        assert!(matches!(
            self.store.queue_dv_conversion(file, 1).await.expect(state),
            QueueDvConversionOutcome::Queued(_)
        ));
        let is = |done: Result<bool, _>| assert!(done.expect(state), "{state}");
        if state != "queued" {
            is(self.store.mark_dv_conversion_running(file, 80_000).await);
        }
        if ["verified", "committed"].contains(&state) {
            is(self
                .store
                .mark_dv_conversion_verified(file, Some("fel"), 60_000)
                .await);
        }
        match state {
            "committed" => is(self
                .store
                .mark_dv_conversion_committed(file, Some("/lost/original"), 60_000, 2)
                .await),
            "failed" => is(self.store.mark_dv_conversion_failed(file, "no", 2).await),
            _ => {}
        }
        (item, file)
    }

    fn path(&self, state: &str) -> String {
        format!("{}/{state}.mkv", self.root)
    }

    fn lost(&self, file_id: i64, state: &str) -> DvLostConversion {
        DvLostConversion {
            file_id,
            source_path: self.path(state),
            library_id: Some(self.library),
            library_paths: vec![PathBuf::from(&self.root), PathBuf::from("/lost/second")],
            problem: None,
            is_live: false,
            has_guard: false,
        }
    }
}

async fn all(store: &Arc<dyn Store>) -> Vec<DvLostConversion> {
    store
        .dv_lost_conversions((0, ""), i64::MAX, false)
        .await
        .expect("lost conversions")
}

/// The deletion itself writes the record, with the library that a cascade has
/// already deleted when it reaches the file. Raw SQL stands for a node of an
/// older build, which knows nothing of the record.
#[tokio::test]
async fn every_way_to_delete_a_film_leaves_its_unfinished_dv_conversion() {
    const STATES: [&str; 6] = [
        "none",
        "queued",
        "running",
        "verified",
        "failed",
        "committed",
    ];
    for_each_strandable_backend(|store, backend, raw| async move {
        for way in ["library", "items", "files", "library by an older build"] {
            let films = Films::new(&store, &way.replace(' ', "-")).await;
            let mut expected = Vec::new();
            let mut made = Vec::new();
            for state in STATES {
                let (item, file) = films.film(state).await;
                made.push((item, file));
                if !["none", "committed"].contains(&state) {
                    expected.push(films.lost(file, state));
                }
            }
            match way {
                "library" => assert!(store.delete_library(films.library).await.expect(way)),
                "items" => {
                    for (item, _) in &made {
                        raw.delete("items", *item).await;
                    }
                }
                "files" => {
                    let files: Vec<_> = made.iter().map(|(_, file)| *file).collect();
                    assert_eq!(store.delete_files(&files).await.expect(way), 6);
                }
                _ => raw.delete("libraries", films.library).await,
            }
            for (_, file) in &made {
                let row = store.dv_conversion(*file).await.expect("conversion");
                assert!(row.is_none(), "{backend}: {way}");
            }
            assert_eq!(all(&store).await, expected, "{backend}: {way}");
            for lost in expected {
                assert!(store
                    .settle_dv_lost_conversion(lost.file_id, &lost.source_path, None)
                    .await
                    .expect("forget"));
            }
            assert!(all(&store).await.is_empty(), "{backend}: {way}");
        }
    })
    .await;
}

#[tokio::test]
async fn lost_dv_conversions_are_paged_noted_and_settled_only_under_the_lease() {
    for_each_backend(|store, backend| async move {
        let films = Films::new(&store, "pages").await;
        let (_, first) = films.film("queued").await;
        let (_, second) = films.film("verified").await;
        assert!(store
            .begin_dv_recovery_guard(second, "lost-guard", "/lost/guard", 3)
            .await
            .expect("guard"));
        store.delete_files(&[first, second]).await.expect("delete");
        let (one, mut two) = (films.lost(first, "queued"), films.lost(second, "verified"));
        two.has_guard = true;
        assert_eq!(all(&store).await, [one.clone(), two.clone()], "{backend}");

        for (after, limit, expected) in [
            ((0, ""), 1, vec![one.clone()]),
            ((first, one.source_path.as_str()), 9, vec![two.clone()]),
            ((second, two.source_path.as_str()), 9, vec![]),
            ((0, ""), 0, vec![]),
        ] {
            let page = store.dv_lost_conversions(after, limit, false).await;
            assert_eq!(page.expect("page"), expected, "{backend}: {after:?}");
        }

        // The id is free again. Another film with it has another path, and one
        // at this path without a conversion owns nothing on the disk.
        let (_, reused) = films.film("none").await;
        assert_eq!(reused, first, "{backend}: exercise the reuse of an id");
        assert_eq!(all(&store).await, [one.clone(), two.clone()], "{backend}");
        let (_, live) = films.film("verified").await;
        assert_eq!(live, second, "{backend}");
        two.is_live = true;
        assert_eq!(all(&store).await, [one.clone(), two.clone()], "{backend}");
        // Lost once more, it is recorded anew.
        assert!(store
            .settle_dv_lost_conversion(second, &two.source_path, Some("stuck"))
            .await
            .expect("note"));
        two.problem = Some("stuck".to_owned());
        assert_eq!(
            store
                .dv_lost_conversions((0, ""), 9, true)
                .await
                .expect("problems"),
            [two.clone()],
            "{backend}"
        );
        store.delete_files(&[live]).await.expect("delete again");
        (two.is_live, two.problem) = (false, None);
        assert_eq!(all(&store).await, [one.clone(), two.clone()], "{backend}");

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_millis() as i64;
        let lease = acquired(
            store
                .acquire_lease("lost", "node-a", now, now + 90_000)
                .await
                .expect("lease"),
            backend,
        );
        let next = publication_successor(&lease);
        assert!(store
            .settle_dv_lost_conversion_fenced(first, &one.source_path, Some("away"), &lease, &next)
            .await
            .expect("fenced note"));
        let last = publication_successor(&next);
        for problem in [Some("stale"), None] {
            let stale = store
                .settle_dv_lost_conversion_fenced(first, &one.source_path, problem, &lease, &last)
                .await;
            assert!(!stale.unwrap_or(false), "{backend}: a lease that was lost");
        }
        assert_eq!(
            all(&store).await[0].problem.as_deref(),
            Some("away"),
            "{backend}"
        );
        assert!(store
            .settle_dv_lost_conversion_fenced(first, &one.source_path, None, &next, &last)
            .await
            .expect("fenced end"));
        assert_eq!(all(&store).await, [two], "{backend}");
    })
    .await;
}
