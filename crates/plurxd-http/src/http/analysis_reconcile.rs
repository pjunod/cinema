//! Explicit, previewed reconciliation of pre-worker analysis requests.

use std::collections::BTreeSet;

use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};

use super::{error::ApiError, extract::AdminUser};
use crate::background_jobs::analysis_reconcile::{candidate_in, engines_in};
use crate::state::AppState;

const PAGE_SIZE: i64 = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(default = "preview_default")]
    dry_run: bool,
    #[serde(default)]
    cursor: String,
    #[serde(default)]
    reassign_unavailable: bool,
    #[serde(default)]
    candidates: Vec<Selection>,
}

fn preview_default() -> bool {
    true
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    request_id: String,
    candidate_id: String,
}

/// POST /analysis/reconcile. Preview uses stable keyset pages; apply acts only
/// on exact selections and re-derives every replacement from current facts.
pub async fn reconcile(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(params): Json<Params>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if params.cursor.len() > 128 || params.candidates.len() > PAGE_SIZE as usize {
        return Err(ApiError::BadRequest(
            "Reconciliation page is too large.".into(),
        ));
    }
    if params.dry_run && !params.candidates.is_empty()
        || !params.dry_run && (params.candidates.is_empty() || !params.cursor.is_empty())
    {
        return Err(ApiError::BadRequest(
            "Preview takes a cursor; apply takes exact candidates.".into(),
        ));
    }
    let mut seen = BTreeSet::new();
    for selection in &params.candidates {
        if selection.request_id.is_empty()
            || selection.request_id.len() > 128
            || !seen.insert(&selection.request_id)
            || selection.candidate_id.len() != 64
            || !selection
                .candidate_id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(ApiError::BadRequest(
                "Invalid reconciliation selection.".into(),
            ));
        }
    }
    let engines = engines_in(state.reconcile_context()).await?;
    if params.dry_run {
        let requests = state
            .store
            .analysis_reconciliation_page(&params.cursor, PAGE_SIZE)
            .await?;
        let next_cursor = if requests.len() == PAGE_SIZE as usize {
            requests.last().map(|row| row.request_id.clone())
        } else {
            None
        };
        let mut rows = Vec::with_capacity(requests.len());
        for request in requests {
            rows.push(
                candidate_in(
                    state.reconcile_context(),
                    &request,
                    &engines,
                    params.reassign_unavailable,
                )
                .await?,
            );
        }
        return Ok(Json(
            serde_json::json!({"dry_run":true,"candidates":rows,"next_cursor":next_cursor,
            "node_id":state.node_id,"node_hostnames":super::system::node_hostnames(&state,true).await}),
        ));
    }
    let mut results = Vec::new();
    for selection in params.candidates {
        let mut status = "changed";
        if let Some(old) = state.store.analysis_request(&selection.request_id).await? {
            let current = candidate_in(
                state.reconcile_context(),
                &old,
                &engines,
                params.reassign_unavailable,
            )
            .await?;
            if current.candidate_id == selection.candidate_id {
                if let Some(replacement) = current.replacement {
                    if state
                        .store
                        .reconcile_analysis_request(&old, &replacement, crate::state::clock_ms())
                        .await?
                    {
                        status = "reconciled";
                    }
                }
            }
        }
        results.push(serde_json::json!({"request_id":selection.request_id,"status":status}));
    }
    super::analysis::kick_analysis_queue(&state);
    Ok(Json(serde_json::json!({"dry_run":false,"results":results})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    use plurx_core::store::NewAnalysisRequest;
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn reconciliation_uses_target_engine_and_fences_preview_identity() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let library = state
            .store
            .create_library(&NewLibrary {
                name: "Reconciliation".into(),
                kind: LibraryKind::Movies,
                paths: vec!["/missing-reconciliation-fixture".into()],
                anime: false,
            })
            .await
            .expect("reconciliation fixture");
        let item = state
            .store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Old analysis".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("reconciliation fixture");
        let file_id = state
            .store
            .upsert_file(
                item,
                "/missing-reconciliation-fixture/movie.mkv",
                100,
                1,
                &ProbeResult::default(),
            )
            .await
            .expect("reconciliation fixture");
        let old = state
            .store
            .enqueue_analysis_request(&NewAnalysisRequest {
                request_id: "obsolete".into(),
                file_id,
                source_size: 100,
                source_mtime: 1,
                component: "fragment_index".into(),
                pipeline_version: "obsolete-engine".into(),
                video_identity: "selected-video".into(),
                requested_generation: "old-generation".into(),
                priority: "normal".into(),
                trigger: "background".into(),
                force_rebuild: false,
                target_node_id: "peer-node".into(),
                not_before_ms: 1,
                created_at_ms: 1,
            })
            .await
            .expect("reconciliation fixture");
        let versions = BTreeMap::from([
            (state.node_id.clone(), "a".repeat(64)),
            ("peer-node".into(), "b".repeat(64)),
        ]);
        let preview = candidate_in(state.reconcile_context(), &old, &versions, false)
            .await
            .expect("reconciliation fixture");
        assert!(preview.eligible);
        assert_eq!(preview.reason, "engine_changed");
        let replacement = preview
            .replacement
            .as_ref()
            .expect("reconciliation fixture");
        assert_eq!(replacement.pipeline_version, "b".repeat(64));
        assert_eq!(replacement.target_node_id, "peer-node");
        assert_eq!(replacement.video_identity, old.video_identity);
        assert!(replacement.request_id.len() <= 64);
        assert_eq!(
            candidate_in(state.reconcile_context(), &old, &versions, false)
                .await
                .expect("reconciliation fixture")
                .candidate_id,
            preview.candidate_id,
            "unchanged preview is deterministic"
        );
        let mut updated = old.clone();
        updated.updated_at_ms += 1;
        assert_ne!(
            candidate_in(state.reconcile_context(), &updated, &versions, false)
                .await
                .expect("reconciliation fixture")
                .candidate_id,
            preview.candidate_id,
            "a changed request invalidates its preview"
        );
        let unknown = BTreeMap::from([(state.node_id.clone(), "a".repeat(64))]);
        assert_eq!(
            candidate_in(state.reconcile_context(), &old, &unknown, false)
                .await
                .expect("reconciliation fixture")
                .reason,
            "worker_unknown"
        );
        assert_eq!(
            candidate_in(state.reconcile_context(), &old, &unknown, true)
                .await
                .expect("reconciliation fixture")
                .reason,
            "source_unavailable"
        );
        updated.state = "running".into();
        assert!(
            !candidate_in(state.reconcile_context(), &updated, &versions, true)
                .await
                .expect("reconciliation fixture")
                .eligible
        );
        assert!(state
            .store
            .reconcile_analysis_request(&old, replacement, 10)
            .await
            .expect("reconciliation fixture"));
        let current = state
            .store
            .analysis_request(&replacement.request_id)
            .await
            .expect("reconciliation fixture")
            .expect("reconciliation fixture");
        assert_eq!(
            candidate_in(state.reconcile_context(), &current, &versions, false)
                .await
                .expect("reconciliation fixture")
                .reason,
            "current"
        );
        let mut owned = current.clone();
        owned.requested_generation = "object-version-specific-generation".into();
        assert!(
            !candidate_in(state.reconcile_context(), &owned, &versions, false)
                .await
                .expect("reconciliation fixture")
                .eligible,
            "playback's object-version generation is valid on the current engine"
        );
        owned.pipeline_version = "obsolete-prediction-engine".into();
        owned.requested_generation = "predict:producer-owned".into();
        assert_eq!(
            candidate_in(state.reconcile_context(), &owned, &versions, true)
                .await
                .expect("reconciliation fixture")
                .reason,
            "producer_owned",
            "prediction expiry must retain ownership of its exact request"
        );
    }
}

/// The background pass, driven through the same Store and fixtures.
#[cfg(test)]
mod background_pass_tests {
    use super::*;
    use crate::background_jobs::analysis_reconcile::{reconcile_retired_against, ReconcileReport};
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    use plurx_core::store::{AnalysisRequest, LiveAnalysisEngines, NewAnalysisRequest};
    use std::collections::{BTreeMap, BTreeSet};

    fn inventory(engines: &[(&str, &str)], members: Option<&[&str]>) -> LiveAnalysisEngines {
        LiveAnalysisEngines {
            engines: engines
                .iter()
                .map(|(node, engine)| ((*node).to_owned(), (*engine).to_owned()))
                .collect::<BTreeMap<_, _>>(),
            members: members.map(|members| {
                members
                    .iter()
                    .map(|node| (*node).to_owned())
                    .collect::<BTreeSet<_>>()
            }),
        }
    }

    async fn fixture_file(state: &AppState, name: &str) -> i64 {
        fixture_file_at(
            state,
            name,
            &format!("/missing-reconcile-{name}/movie.mkv"),
            100,
            1,
        )
        .await
    }

    async fn fixture_file_at(
        state: &AppState,
        name: &str,
        path: &str,
        size: i64,
        mtime: i64,
    ) -> i64 {
        let library = state
            .store
            .create_library(&NewLibrary {
                name: format!("Reconcile {name}"),
                kind: LibraryKind::Movies,
                paths: vec![format!("/missing-reconcile-{name}").into()],
                anime: false,
            })
            .await
            .expect("library");
        let item = state
            .store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: format!("Reconcile {name}"),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        state
            .store
            .upsert_file(item, path, size, mtime, &ProbeResult::default())
            .await
            .expect("file")
    }

    async fn queued(state: &AppState, name: &str, engine: &str, target: &str) -> AnalysisRequest {
        let file_id = fixture_file(state, name).await;
        enqueue(state, name, file_id, (100, 1), engine, target).await
    }

    /// A queued row over a real source on this node, so the reassign path's
    /// source check passes.
    async fn queued_on_disk(
        state: &AppState,
        dir: &std::path::Path,
        name: &str,
        engine: &str,
        target: &str,
    ) -> AnalysisRequest {
        let path = dir.join(format!("{name}.mkv"));
        std::fs::write(&path, [0_u8; 100]).expect("source");
        let mtime = std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_secs() as i64;
        let file_id = fixture_file_at(state, name, path.to_str().expect("utf-8"), 100, mtime).await;
        enqueue(state, name, file_id, (100, mtime), engine, target).await
    }

    async fn enqueue(
        state: &AppState,
        name: &str,
        file_id: i64,
        (source_size, source_mtime): (i64, i64),
        engine: &str,
        target: &str,
    ) -> AnalysisRequest {
        state
            .store
            .enqueue_analysis_request(&NewAnalysisRequest {
                request_id: format!("reconcile-{name}"),
                file_id,
                source_size,
                source_mtime,
                component: "fragment_index".into(),
                pipeline_version: engine.into(),
                video_identity: "selected-video".into(),
                requested_generation: format!("{name}-generation"),
                priority: "normal".into(),
                trigger: "background".into(),
                force_rebuild: false,
                target_node_id: target.into(),
                not_before_ms: 1,
                created_at_ms: 1,
            })
            .await
            .expect("enqueue")
    }

    /// Two digests queued, only one target fresh: exactly the rows whose
    /// target reports a different engine are replaced; a current row and a
    /// row whose target is unreported stay as they are.
    #[tokio::test]
    async fn the_background_pass_retires_only_rows_whose_own_target_reports_a_new_engine() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let (live, old) = ("a".repeat(64), "b".repeat(64));
        let local = state.node_id.clone();
        let retired = queued(&state, "retired", &old, &local).await;
        let current = queued(&state, "current", &live, &local).await;
        let unfresh = queued(&state, "unfresh", &old, "silent-peer").await;
        let engines = inventory(
            &[(local.as_str(), live.as_str())],
            Some(&[local.as_str(), "silent-peer"]),
        );
        let ctx = state.reconcile_context();
        let mut cursor = String::new();
        let report =
            reconcile_retired_against(ctx, &engines, &BTreeMap::new(), &mut cursor, 400, false)
                .await
                .expect("pass");
        assert_eq!(
            (
                report.retired,
                report.replaced,
                report.skipped_unfresh,
                report.wrapped
            ),
            (1, 1, 1, true)
        );
        assert!(cursor.is_empty(), "a wrapped pass starts over next time");
        let after = |id: &str| {
            let state = state.clone();
            let id = id.to_owned();
            async move {
                state
                    .store
                    .analysis_request(&id)
                    .await
                    .expect("read")
                    .expect("row")
            }
        };
        let predecessor = after(&retired.request_id).await;
        assert_eq!(predecessor.state, "cancelled");
        assert_eq!(predecessor.last_error_code, "request_reconciled");
        assert_eq!(after(&current.request_id).await.state, "queued");
        assert_eq!(after(&unfresh.request_id).await.state, "queued");
        let page = state
            .store
            .analysis_reconciliation_page("", 100)
            .await
            .expect("page");
        let successor = page
            .iter()
            .find(|row| row.file_id == retired.file_id && row.state == "queued")
            .expect("a queued successor under the live engine");
        assert_eq!(successor.pipeline_version, live);
        assert_eq!(successor.target_node_id, local);

        // A second pass finds nothing left to retire; a learner's pass
        // ignores rows that name another node.
        let again =
            reconcile_retired_against(ctx, &engines, &BTreeMap::new(), &mut cursor, 400, true)
                .await
                .expect("pass");
        assert_eq!((again.retired, again.replaced), (0, 0));
    }

    /// A retry made while the inventory was unknown names the engine its
    /// failure named. Once its target reports another, that forced, still
    /// queued retry is replaced like any other request nothing claims: it
    /// ends, and the rebuild it asked for is queued under the live engine.
    #[tokio::test]
    async fn the_background_pass_replaces_a_stranded_admin_retry() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let (live, old) = ("a".repeat(64), "b".repeat(64));
        let local = state.node_id.clone();
        let original = queued(&state, "stranded-retry", &old, &local).await;
        let claimed = state
            .store
            .claim_analysis_request(&local, 10, 1_010)
            .await
            .expect("claim")
            .expect("claimed");
        assert_eq!(claimed.request_id, original.request_id);
        assert!(state
            .store
            .fail_analysis_request(
                &original.request_id,
                &local,
                claimed.fence,
                "index_source_io",
                11
            )
            .await
            .expect("fail"));
        let retry = state
            .store
            .retry_analysis_request_admin(&original.request_id, "stranded-retry-forced", 20, None)
            .await
            .expect("retry")
            .expect("a successor");
        assert_eq!(
            (retry.pipeline_version.as_str(), retry.force_rebuild),
            (old.as_str(), true),
            "an unknown inventory judges nothing"
        );

        let engines = inventory(&[(local.as_str(), live.as_str())], Some(&[local.as_str()]));
        let mut cursor = String::new();
        let report = reconcile_retired_against(
            state.reconcile_context(),
            &engines,
            &BTreeMap::new(),
            &mut cursor,
            400,
            false,
        )
        .await
        .expect("pass");
        assert_eq!((report.retired, report.replaced), (1, 1));
        let stranded = state
            .store
            .analysis_request(&retry.request_id)
            .await
            .expect("read")
            .expect("row");
        assert_eq!(
            (stranded.state.as_str(), stranded.last_error_code.as_str()),
            ("cancelled", "request_reconciled")
        );
        let page = state
            .store
            .analysis_reconciliation_page("", 100)
            .await
            .expect("page");
        let successor = page
            .iter()
            .find(|row| row.file_id == original.file_id && row.state == "queued")
            .expect("the rebuild is queued under the live engine");
        assert_eq!(
            (
                successor.pipeline_version.as_str(),
                successor.target_node_id.as_str(),
                successor.force_rebuild
            ),
            (live.as_str(), local.as_str(), true)
        );
        // The failure it retried names a retired engine: it is no cause.
        let live_engines = plurx_core::store::LiveAnalysisEngines {
            engines: [(local.clone(), live.clone())].into(),
            members: None,
        };
        let overview = state
            .store
            .job_overview(1_000, Some(&live_engines))
            .await
            .expect("overview");
        assert!(overview.causes.is_empty(), "{:?}", overview.causes);
    }

    /// The subtitle half of the pass. Backfill rows are retired and left for
    /// discovery to find again, and a viewer's row keeps its demand under a
    /// live engine. Nothing is retired while a member is silent: it may be
    /// the one worker that can still claim the row.
    #[tokio::test]
    async fn stranded_subtitle_sources_are_retired_without_losing_a_viewers_demand() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let (live, old) = ("a".repeat(64), "b".repeat(64));
        let local = state.node_id.clone();
        let mut rows = Vec::new();
        for (name, engine, priority) in [
            ("sub-current", &live, "normal"),
            ("sub-backfill", &old, "normal"),
            ("sub-viewer", &old, "foreground"),
        ] {
            let stamp = plurx_core::store::SubtitleSourceStamp {
                file_id: fixture_file(&state, name).await,
                source_size: 100,
                source_mtime: 1,
                pipeline_version: plurx_core::store::subtitle_source_pipeline_version(engine),
            };
            rows.push(
                state
                    .store
                    .enqueue_or_promote_subtitle_source(&stamp, priority, 10)
                    .await
                    .expect("enqueue")
                    .expect("request"),
            );
        }
        let engines = inventory(&[(local.as_str(), live.as_str())], Some(&[local.as_str()]));
        let ctx = state.reconcile_context();
        let mut cursor = String::new();
        let learner =
            reconcile_retired_against(ctx, &engines, &BTreeMap::new(), &mut cursor, 400, true)
                .await
                .expect("learner pass");
        assert_eq!(learner.retired_subtitles, 0, "voters retire these");
        let partial = inventory(
            &[(local.as_str(), live.as_str())],
            Some(&[local.as_str(), "silent-member"]),
        );
        let mut cursor = String::new();
        let silent =
            reconcile_retired_against(ctx, &partial, &BTreeMap::new(), &mut cursor, 400, false)
                .await
                .expect("partial pass");
        assert_eq!(silent.retired_subtitles, 0, "a member has not reported");
        let mut cursor = String::new();
        let report =
            reconcile_retired_against(ctx, &engines, &BTreeMap::new(), &mut cursor, 400, false)
                .await
                .expect("pass");
        assert_eq!((report.retired_subtitles, report.replaced), (2, 0));

        let page = state
            .store
            .analysis_reconciliation_page("", 100)
            .await
            .expect("page");
        let mut left = page
            .iter()
            .map(|row| {
                (
                    row.file_id,
                    row.priority.as_str(),
                    row.pipeline_version.as_str(),
                )
            })
            .collect::<Vec<_>>();
        left.sort_unstable();
        let version = plurx_core::store::subtitle_source_pipeline_version(&live);
        let mut expected = vec![
            (rows[0].file_id, "normal", version.as_str()),
            (rows[2].file_id, "foreground", version.as_str()),
        ];
        expected.sort_unstable();
        assert_eq!(left, expected);

        let mut cursor = String::new();
        let again =
            reconcile_retired_against(ctx, &engines, &BTreeMap::new(), &mut cursor, 400, false)
                .await
                .expect("pass");
        assert_eq!(again.retired_subtitles, 0);
    }

    /// A successor that already ended serves nobody, so it does not release
    /// the viewer's stranded request.
    #[tokio::test]
    async fn a_viewers_stranded_subtitle_source_waits_when_its_successor_has_ended() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let (live, old) = ("a".repeat(64), "b".repeat(64));
        let local = state.node_id.clone();
        let file_id = fixture_file(&state, "sub-ended").await;
        let mut rows = Vec::new();
        for engine in [&live, &old] {
            let stamp = plurx_core::store::SubtitleSourceStamp {
                file_id,
                source_size: 100,
                source_mtime: 1,
                pipeline_version: plurx_core::store::subtitle_source_pipeline_version(engine),
            };
            let row = state
                .store
                .enqueue_or_promote_subtitle_source(&stamp, "foreground", 10)
                .await
                .expect("enqueue")
                .expect("request");
            if engine == &live {
                assert!(state
                    .store
                    .cancel_analysis_request_admin(&row.request_id, 11)
                    .await
                    .expect("cancel")
                    .is_some());
            }
            rows.push(row);
        }
        let engines = inventory(&[(local.as_str(), live.as_str())], Some(&[local.as_str()]));
        let mut cursor = String::new();
        let report = reconcile_retired_against(
            state.reconcile_context(),
            &engines,
            &BTreeMap::new(),
            &mut cursor,
            400,
            false,
        )
        .await
        .expect("pass");
        assert_eq!(report.retired_subtitles, 0);
        for (row, expected) in rows.iter().zip(["cancelled", "queued"]) {
            let after = state
                .store
                .analysis_request(&row.request_id)
                .await
                .expect("read")
                .expect("row");
            assert_eq!(after.state, expected);
        }
    }

    /// A submitted request is as stranded as a queued one while its build
    /// names a retired engine: no worker takes that build. One whose engine
    /// still runs is the worker's.
    #[tokio::test]
    async fn a_submitted_request_of_a_retired_engine_is_replaced() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let (live, old) = ("a".repeat(64), "b".repeat(64));
        let local = state.node_id.clone();
        let mut rows = Vec::new();
        for (name, engine) in [("built-current", &live), ("built-retired", &old)] {
            let row = queued(&state, name, engine, &local).await;
            let claimed = state
                .store
                .claim_analysis_request(&local, row.not_before_ms.max(10), i64::MAX / 2)
                .await
                .expect("claim")
                .expect("claimable");
            assert_eq!(claimed.request_id, row.request_id);
            // The current row's build is one this binary makes; the other's
            // recipe does not matter, since its engine is gone.
            let file = state
                .store
                .get_file(claimed.file_id)
                .await
                .expect("read file")
                .expect("file");
            let (video, _) =
                crate::fragindex::video_identity_options_any_node(state.store.as_ref(), &file)
                    .await
                    .expect("identities")[0]
                    .clone();
            let source = "c".repeat(64);
            let pipeline = crate::fragment_index_cluster::pipeline_digest(&file, engine, video);
            let job = plurx_core::store::NewClusterFragmentIndexJob {
                cache_key: plurx_core::store::cluster_fragment_index_key(
                    claimed.file_id,
                    claimed.source_size,
                    claimed.source_mtime,
                    &source,
                    &pipeline,
                )
                .expect("cache key"),
                file_id: claimed.file_id,
                source_size: claimed.source_size,
                source_mtime: claimed.source_mtime,
                source_sha256: source,
                pipeline_sha256: pipeline,
                priority: claimed.priority.clone(),
                trigger: claimed.trigger.clone(),
                target_node_id: claimed.target_node_id.clone(),
                not_before_ms: 11,
                created_at_ms: 11,
            };
            assert!(state
                .store
                .submit_fragment_index_analysis(&claimed, &job, 11)
                .await
                .expect("submit"));
            rows.push(row.request_id);
        }
        let engines = inventory(&[(local.as_str(), live.as_str())], Some(&[local.as_str()]));
        let mut cursor = String::new();
        let report = reconcile_retired_against(
            state.reconcile_context(),
            &engines,
            &BTreeMap::new(),
            &mut cursor,
            400,
            false,
        )
        .await
        .expect("pass");
        assert_eq!((report.retired, report.replaced), (1, 1));
        for (id, expected) in rows.iter().zip(["submitted", "cancelled"]) {
            let after = state
                .store
                .analysis_request(id)
                .await
                .expect("read")
                .expect("row");
            assert_eq!(after.state, expected);
        }
        let current = state
            .store
            .analysis_request(&rows[0])
            .await
            .expect("read")
            .expect("row");
        let preview = candidate_in(state.reconcile_context(), &current, &engines.engines, false)
            .await
            .expect("preview");
        assert_eq!((preview.reason, preview.eligible), ("worker_owned", false));
        let mut cursor = String::new();
        let again = reconcile_retired_against(
            state.reconcile_context(),
            &engines,
            &BTreeMap::new(),
            &mut cursor,
            400,
            false,
        )
        .await
        .expect("pass");
        assert_eq!((again.retired, again.replaced), (0, 0));
    }

    /// A request whose build is queued under `pipeline`, as the analysis
    /// worker leaves it.
    async fn submitted(
        state: &AppState,
        file: &plurx_core::domain::MediaFile,
        name: &str,
        engine: &str,
        identity: &str,
        pipeline: String,
    ) -> AnalysisRequest {
        let row = state
            .store
            .enqueue_analysis_request(&NewAnalysisRequest {
                request_id: format!("recipe-{name}"),
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                component: "fragment_index".into(),
                pipeline_version: engine.into(),
                video_identity: identity.into(),
                requested_generation: format!("{name}-generation"),
                priority: "normal".into(),
                trigger: "background".into(),
                force_rebuild: false,
                target_node_id: state.node_id.clone(),
                not_before_ms: 1,
                created_at_ms: 1,
            })
            .await
            .expect("enqueue");
        let claimed = state
            .store
            .claim_analysis_request(&state.node_id, 10, i64::MAX / 2)
            .await
            .expect("claim")
            .expect("claimable");
        assert_eq!(claimed.request_id, row.request_id);
        let source = "c".repeat(64);
        let job = plurx_core::store::NewClusterFragmentIndexJob {
            cache_key: plurx_core::store::cluster_fragment_index_key(
                file.id, file.size, file.mtime, &source, &pipeline,
            )
            .expect("cache key"),
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            source_sha256: source,
            pipeline_sha256: pipeline,
            priority: claimed.priority.clone(),
            trigger: claimed.trigger.clone(),
            target_node_id: claimed.target_node_id.clone(),
            not_before_ms: 11,
            created_at_ms: 11,
        };
        assert!(state
            .store
            .submit_fragment_index_analysis(&claimed, &job, 11)
            .await
            .expect("submit"));
        state
            .store
            .analysis_request(&row.request_id)
            .await
            .expect("read")
            .expect("row")
    }

    /// A release that changes the copy recipe strands the builds queued under
    /// the old one although the engine still runs. Each is replaced once, and
    /// only when every member is known to run this build; every recipe some
    /// node still makes, whatever its Dolby Vision capability, is left alone.
    #[tokio::test]
    async fn a_build_of_a_retired_recipe_is_replaced_only_when_every_member_agrees() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let local = state.node_id.clone();
        let (engine, peers_engine) = ("a".repeat(64), "b".repeat(64));
        let library = state
            .store
            .create_library(&NewLibrary {
                name: "Recipes".into(),
                kind: LibraryKind::Movies,
                paths: vec!["/missing-recipes".into()],
                anime: false,
            })
            .await
            .expect("library");
        let item = state
            .store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Recipes".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file_id = state
            .store
            .upsert_file(
                item,
                "/missing-recipes/movie.mkv",
                100,
                1,
                &ProbeResult {
                    video_codec: Some("hevc".into()),
                    hdr: Some("dolby_vision".into()),
                    ..ProbeResult::default()
                },
            )
            .await
            .expect("file");
        let file = state
            .store
            .get_file(file_id)
            .await
            .expect("read file")
            .expect("file");
        let videos = crate::fragindex::video_identity_options_any_node(state.store.as_ref(), &file)
            .await
            .expect("identities");
        assert!(videos.len() > 1, "the fixture has more than one recipe");
        let mut kept = Vec::new();
        for (index, (video, identity)) in videos.iter().enumerate() {
            // Alternate the engines: a recipe the peer's engine yields is as
            // live as one of this node's.
            let made_by = [&engine, &peers_engine][index % 2];
            let digest = crate::fragment_index_cluster::pipeline_digest(&file, made_by, *video);
            kept.push(
                submitted(
                    &state,
                    &file,
                    &format!("kept-{index}"),
                    &engine,
                    identity,
                    digest,
                )
                .await,
            );
        }
        let stranded = submitted(
            &state,
            &file,
            "stranded",
            &engine,
            "an identity of the old recipe",
            "d".repeat(64),
        )
        .await;
        let live = inventory(
            &[
                (local.as_str(), engine.as_str()),
                ("peer", peers_engine.as_str()),
            ],
            Some(&[local.as_str(), "peer"]),
        );
        let ctx =
            |build: &'static str| crate::background_jobs::analysis_reconcile::ReconcileContext {
                build,
                ..state.reconcile_context()
            };
        let builds = |peer: Option<&str>| {
            peer.map(|build| ("peer".to_owned(), build.to_owned()))
                .into_iter()
                .collect::<BTreeMap<_, _>>()
        };
        let silent = inventory(
            &[(local.as_str(), engine.as_str())],
            Some(&[local.as_str(), "peer"]),
        );
        let unread = inventory(
            &[
                (local.as_str(), engine.as_str()),
                ("peer", peers_engine.as_str()),
            ],
            None,
        );
        for (why, inventory, build, peer) in [
            ("a peer on another build", &live, "v1", Some("v0")),
            ("a peer too old to say", &live, "v1", None),
            ("a silent member", &silent, "v1", Some("v1")),
            ("unread membership", &unread, "v1", Some("v1")),
            ("a build with no name", &live, "unknown", Some("unknown")),
            ("a changed checkout", &live, "v1-dirty", Some("v1-dirty")),
        ] {
            let report = reconcile_retired_against(
                ctx(build),
                inventory,
                &builds(peer),
                &mut String::new(),
                400,
                false,
            )
            .await
            .expect("pass");
            assert_eq!((report.retired, report.replaced), (0, 0), "{why}");
        }

        let agreed = builds(Some("v1"));
        let mut cursor = String::new();
        let report = reconcile_retired_against(ctx("v1"), &live, &agreed, &mut cursor, 400, false)
            .await
            .expect("pass");
        assert_eq!(
            (report.retired, report.retired_recipe, report.replaced),
            (1, 1, 1)
        );
        for row in &kept {
            let after = state
                .store
                .analysis_request(&row.request_id)
                .await
                .expect("read")
                .expect("row");
            assert_eq!(after.state, "submitted", "{}", row.request_id);
        }
        let old = state
            .store
            .analysis_request(&stranded.request_id)
            .await
            .expect("read")
            .expect("row");
        assert_eq!(
            (old.state.as_str(), old.last_error_code.as_str()),
            ("cancelled", "request_reconciled")
        );
        let build = state
            .store
            .cluster_fragment_index_job(&stranded.result_cache_key, &local)
            .await
            .expect("read build");
        assert!(
            build.is_none_or(|build| build.state != "queued"),
            "the build nobody can make leaves the queue with its request"
        );
        let page = state
            .store
            .analysis_reconciliation_page("", 100)
            .await
            .expect("page");
        let successors = page
            .iter()
            .filter(|row| row.state == "queued")
            .collect::<Vec<_>>();
        assert_eq!(successors.len(), 1);
        assert_eq!(
            (
                successors[0].pipeline_version.as_str(),
                successors[0].target_node_id.as_str(),
                successors[0].video_identity.as_str(),
            ),
            (
                engine.as_str(),
                local.as_str(),
                stranded.video_identity.as_str()
            )
        );
        // A second pass, and a second voter holding the old snapshot, add
        // nothing.
        let mut cursor = String::new();
        let again = reconcile_retired_against(ctx("v1"), &live, &agreed, &mut cursor, 400, false)
            .await
            .expect("pass");
        assert_eq!((again.retired, again.replaced), (0, 0));
    }

    /// No inventory, no retirement: an empty map is unknown, not "every
    /// engine retired".
    #[tokio::test]
    async fn an_empty_inventory_retires_nothing() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let row = queued(&state, "empty", &"b".repeat(64), &state.node_id.clone()).await;
        let mut cursor = String::new();
        let report = reconcile_retired_against(
            state.reconcile_context(),
            &LiveAnalysisEngines::default(),
            &BTreeMap::new(),
            &mut cursor,
            400,
            false,
        )
        .await
        .expect("pass");
        assert_eq!(report, ReconcileReport::default());
        assert_eq!(
            state
                .store
                .analysis_request(&row.request_id)
                .await
                .expect("read")
                .expect("row")
                .state,
            "queued"
        );
    }

    /// A row some live worker can still claim is not stranded, whatever its
    /// own target runs: an idle member running the row's engine takes it
    /// through the claim's cross-node arm. The pass and the health's
    /// `incompatible` agree on that (review S7); before, the pass replaced
    /// it because its target reported something else.
    #[tokio::test]
    async fn a_row_another_live_worker_can_claim_is_left_alone() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let (mine, theirs) = ("a".repeat(64), "b".repeat(64));
        let local = state.node_id.clone();
        let row = queued(&state, "claimable", &theirs, &local).await;
        let engines = inventory(
            &[
                (local.as_str(), mine.as_str()),
                ("idle-peer", theirs.as_str()),
            ],
            Some(&[local.as_str(), "idle-peer"]),
        );
        let mut cursor = String::new();
        let report = reconcile_retired_against(
            state.reconcile_context(),
            &engines,
            &BTreeMap::new(),
            &mut cursor,
            400,
            false,
        )
        .await
        .expect("pass");
        assert_eq!((report.retired, report.replaced), (0, 0));
        let after = state
            .store
            .analysis_request(&row.request_id)
            .await
            .expect("read")
            .expect("row");
        assert_eq!(after.state, "queued");
        assert!(!engines.is_stranded(&after));
    }

    /// A pass keeps this node's own engine on record, and only its own: a
    /// silent node is judged by what it last wrote itself.
    #[tokio::test]
    async fn a_pass_records_the_engine_this_node_runs() {
        use crate::background_jobs::analysis_reconcile::record_own_engine;
        let (_, state) = crate::http::tests::test_app_with_state();
        let key = plurx_core::store::last_analysis_engine_key(&state.node_id);
        let recorded = || async { state.store.get_setting(&key).await.expect("read") };
        assert_eq!(recorded().await, None);
        for engine in ["engine-1", "engine-1", "engine-2", "engine-1"] {
            record_own_engine(state.reconcile_context(), engine)
                .await
                .expect("record");
            assert_eq!(recorded().await.as_deref(), Some(engine));
        }

        // The pass itself does it, when this node knows its engine; without
        // a usable FFmpeg it has none to record and leaves the row alone.
        let expected = if crate::ffmpeg::fragment_index_engine_is_current().await {
            crate::ffmpeg::fragment_index_engine_digest().await
        } else {
            "engine-1".to_owned()
        };
        crate::background_jobs::analysis_reconcile::reconcile_retired(
            state.reconcile_context(),
            &mut String::new(),
            10,
            true,
        )
        .await
        .expect("pass");
        assert_eq!(recorded().await, Some(expected));
    }

    /// A stranded row whose target is not a committed member is re-homed
    /// here through the reassign path, source checked on this node; a
    /// silent member's row stays; a removed target's row is never touched —
    /// removal retires it and the reconcile statements refuse it.
    #[tokio::test]
    async fn a_stranded_row_whose_target_left_membership_is_rehomed_here() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let dir = tempfile::tempdir().expect("sources");
        let (live, old) = ("a".repeat(64), "b".repeat(64));
        let local = state.node_id.clone();
        let departed = queued_on_disk(&state, dir.path(), "departed", &old, "departed-node").await;
        let silent = queued_on_disk(&state, dir.path(), "silent", &old, "silent-member").await;
        let removed = queued_on_disk(&state, dir.path(), "removed", &old, "removed-node").await;
        state
            .store
            .put_setting("internal.cluster_job_owner_removed.removed-node", "1")
            .await
            .expect("removal fence");
        // A current local engine does not prove that a silent target left.
        // Unknown membership must leave every queued request untouched.
        let unknown = inventory(&[(local.as_str(), live.as_str())], None);
        let mut unknown_cursor = String::new();
        let unknown_report = reconcile_retired_against(
            state.reconcile_context(),
            &unknown,
            &BTreeMap::new(),
            &mut unknown_cursor,
            400,
            false,
        )
        .await
        .expect("unknown membership pass");
        assert_eq!(
            (
                unknown_report.retired,
                unknown_report.absent_target,
                unknown_report.replaced
            ),
            (0, 0, 0),
        );
        for row in [&departed, &silent, &removed] {
            assert_eq!(
                state
                    .store
                    .analysis_request(&row.request_id)
                    .await
                    .expect("read")
                    .expect("row")
                    .state,
                "queued"
            );
        }
        let engines = inventory(
            &[(local.as_str(), live.as_str())],
            Some(&[local.as_str(), "silent-member"]),
        );
        let mut cursor = String::new();
        let report = reconcile_retired_against(
            state.reconcile_context(),
            &engines,
            &BTreeMap::new(),
            &mut cursor,
            400,
            false,
        )
        .await
        .expect("pass");
        assert_eq!(
            (
                report.retired,
                report.absent_target,
                report.replaced,
                report.skipped_unfresh
            ),
            (2, 2, 1, 1),
            "departed and removed are absent; only departed commits; silent waits"
        );
        let state_of = |id: String| {
            let state = state.clone();
            async move {
                state
                    .store
                    .analysis_request(&id)
                    .await
                    .expect("read")
                    .expect("row")
                    .state
            }
        };
        assert_eq!(state_of(departed.request_id.clone()).await, "cancelled");
        assert_eq!(state_of(silent.request_id.clone()).await, "queued");
        assert_eq!(state_of(removed.request_id.clone()).await, "queued");
        let page = state
            .store
            .analysis_reconciliation_page("", 100)
            .await
            .expect("page");
        let successor = page
            .iter()
            .find(|row| row.file_id == departed.file_id && row.state == "queued")
            .expect("a queued successor on this node");
        assert_eq!(
            (
                successor.target_node_id.as_str(),
                successor.pipeline_version.as_str()
            ),
            (local.as_str(), live.as_str())
        );
    }
}
