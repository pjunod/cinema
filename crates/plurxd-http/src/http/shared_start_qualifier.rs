//! The shared-start qualifier: a dry run of the shared Source start contract
//! over real titles, for an operator.
//!
//! For each title and each client it plans the start as shared playback
//! plans it ([`super::hls::plan_source_start_rehearsal`]) and rehearses the
//! growing copy's start
//! ([`crate::transcode::TranscodeManager::rehearse_source_growing_start`]),
//! and records one line: the file, the client, the verdict, the stage that
//! refused and its reason, and how long the first presentation window took.
//! It is the landing gate for shared playback changes
//! (docs/PLAYBACK-TESTING.md, "Shared-start qualification").
//!
//! A run is a background task an admin starts (`POST`) on the node that
//! reads the files; `GET` returns its progress and the lines after a cursor.
//! One runs at a time per process; the result is process-local and a restart
//! forgets it. A run creates no session and writes nothing to the store. It
//! takes the node's background turn per title and stops, reporting `yielded`,
//! when playback wants the node: it is not resumed by a timer, the operator
//! starts it again from `next_file_id`.

use std::sync::{Arc, LazyLock, Mutex};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use plurx_core::domain::MediaFile;
use plurx_core::playback::PlaybackMethod;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::error::ApiError;
use super::extract::AdminUser;
use crate::state::AppState;

/// One client the qualifier asks as: the capability document that client
/// sends and the transport it names on its create.
pub(crate) struct QualifierClient {
    pub(crate) name: &'static str,
    caps: &'static str,
    /// `hlsjs` for the web player over hls.js, `native` for Safari's own
    /// HLS; the native apps send none.
    transport: Option<&'static str>,
}
impl QualifierClient {
    pub(crate) fn caps(&self) -> plurx_core::playback::DeviceCaps {
        serde_json::from_str(self.caps).expect("a qualifier client document parses")
    }
}

/// The clients a shared library is played from. Each document is what that
/// client's own capability builder emits for a current HDR device
/// (`web/player/decode-tiers.js`, `clients/apple/Sources/Caps.swift`,
/// `clients/android/.../CapsPolicy.kt`); values a device measures at run
/// time are fixed at a Dolby Vision capable device's.
pub(crate) const CLIENTS: [QualifierClient; 5] = [
    QualifierClient {
        name: "safari-macos",
        caps: include_str!("shared_start_qualifier/clients/safari-macos.json"),
        transport: Some("native"),
    },
    QualifierClient {
        name: "chrome-hlsjs",
        caps: include_str!("shared_start_qualifier/clients/chrome-hlsjs.json"),
        transport: Some("hlsjs"),
    },
    QualifierClient {
        name: "tvos",
        caps: include_str!("shared_start_qualifier/clients/tvos.json"),
        transport: None,
    },
    QualifierClient {
        name: "ios",
        caps: include_str!("shared_start_qualifier/clients/ios.json"),
        transport: None,
    },
    QualifierClient {
        name: "android",
        caps: include_str!("shared_start_qualifier/clients/android.json"),
        transport: None,
    },
];

/// Which of a library's files a run covers.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Scope {
    #[default]
    All,
    /// Files the scan found HDR or Dolby Vision signalling on.
    Hdr,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartRun {
    /// Every file of this library, narrowed by `scope`.
    pub(crate) library_id: Option<i64>,
    #[serde(default)]
    pub(crate) scope: Scope,
    /// Files added to the run whatever the library and scope say (a control
    /// title).
    #[serde(default)]
    pub(crate) file_ids: Vec<i64>,
    /// Client names from [`CLIENTS`]; empty means all of them.
    #[serde(default)]
    pub(crate) clients: Vec<String>,
    /// Skip files with a smaller id: where a yielded or stopped run resumes.
    pub(crate) from_file_id: Option<i64>,
    /// Playback positions in seconds. Empty keeps the start-at-zero default.
    #[serde(default)]
    pub(crate) positions: Vec<f64>,
}

#[derive(Default)]
struct Run {
    id: Option<uuid::Uuid>,
    state: &'static str,
    started_at_ms: i64,
    ended_at_ms: Option<i64>,
    files_total: usize,
    files_done: usize,
    /// The first file a run that ended early did not finish.
    next_file_id: Option<i64>,
    error: Option<String>,
    lines: Vec<serde_json::Value>,
    stop: Option<CancellationToken>,
}

static RUN: LazyLock<Mutex<Run>> = LazyLock::new(|| {
    Mutex::new(Run {
        state: "idle",
        ..Run::default()
    })
});

fn run() -> std::sync::MutexGuard<'static, Run> {
    RUN.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Run {
    fn check_id(&self, id: Option<uuid::Uuid>) -> Result<(), ApiError> {
        if id.is_some() && self.id != id {
            return Err(ApiError::Conflict(
                "the requested qualification run is no longer current".into(),
            ));
        }
        Ok(())
    }

    fn fail_if_running(&mut self, id: uuid::Uuid, ended_at_ms: i64) {
        if self.id == Some(id) && self.state == "running" {
            self.state = "failed";
            self.error = Some("the run ended unexpectedly".into());
            self.ended_at_ms = Some(ended_at_ms);
            self.stop = None;
        }
    }

    fn snapshot(&self, node_id: &str, after: usize) -> serde_json::Value {
        let after = after.min(self.lines.len());
        serde_json::json!({
            "run_id": self.id,
            "state": self.state,
            "node_id": node_id,
            // Reads are admitted by this node's background turn only; they are
            // not arbitrated against a viewer's reads of the same disk.
            "arbitration": "node_local",
            "started_at_ms": self.started_at_ms,
            "ended_at_ms": self.ended_at_ms,
            "files_total": self.files_total,
            "files_done": self.files_done,
            "next_file_id": self.next_file_id,
            "error": self.error,
            "lines": &self.lines[after..],
            "next": self.lines.len(),
        })
    }
}

fn is_hdr(file: &MediaFile) -> bool {
    file.hdr.is_some() || file.hdr_format.is_some() || plurx_core::playback::is_dolby_vision(file)
}

/// The refusal a planning error names: its stable code where it has one.
fn plan_refusal(error: &ApiError) -> String {
    match error {
        ApiError::Typed { code, .. } | ApiError::TypedRetry { code, .. } => (*code).to_owned(),
        ApiError::Unprocessable(body) => body
            .get("code")
            .and_then(serde_json::Value::as_str)
            .map_or_else(|| body.to_string(), str::to_owned),
        ApiError::BadRequest(reason)
        | ApiError::Conflict(reason)
        | ApiError::UnsupportedMedia(reason)
        | ApiError::ServiceUnavailable(reason) => reason.clone(),
        other => format!("{other:?}"),
    }
}

/// The create body `client` posts for a copy start of this title, with the
/// asks its player derives from the decision it was given.
fn create_body(
    client: &QualifierClient,
    asks: Option<&plurx_core::playback::Decision>,
    position: f64,
) -> super::hls::CreateSession {
    super::hls::CreateSession {
        playback_id: uuid::Uuid::new_v4().to_string(),
        request_id: Some(uuid::Uuid::new_v4().to_string()),
        presentation: Some("vod".into()),
        caps: Some(client.caps()),
        copy: Some(true),
        start: Some(position),
        aac: asks.map(|decision| decision.transcode_audio),
        preserve_dolby_vision: asks.map(|decision| decision.preserve_dolby_vision),
        transport: client.transport.map(str::to_owned),
        ..Default::default()
    }
}

fn line(
    file: Option<&MediaFile>,
    file_id: i64,
    client: &QualifierClient,
    position: f64,
    mut fields: serde_json::Value,
) -> serde_json::Value {
    let object = fields.as_object_mut().expect("a line object");
    object.insert("file_id".into(), file_id.into());
    object.insert("client".into(), client.name.into());
    object.insert("position_seconds".into(), position.into());
    object.insert("arbitration".into(), "node_local".into());
    if let Some(file) = file {
        object.insert("video_codec".into(), file.video_codec.clone().into());
        object.insert("hdr_format".into(), file.hdr_format.clone().into());
    }
    fields
}

/// Qualify one title for one client. `Err` carries the line of a run that
/// must end here (yielded or stopped), which is no verdict on the title.
async fn qualify(
    state: &AppState,
    file_id: i64,
    client: &QualifierClient,
    admission: &Arc<plurxd_admission::fragment_admission::FragmentAdmission>,
    position: f64,
    stop: &CancellationToken,
) -> Result<serde_json::Value, serde_json::Value> {
    let client_started = std::time::Instant::now();
    let refused_plan = |reason: String| {
        line(
            None,
            file_id,
            client,
            position,
            serde_json::json!({"verdict": "refused", "stage": "qualifier.plan", "reason": reason, "case_wall_ms": client_started.elapsed().as_millis() as u64}),
        )
    };
    // The player's two steps: a decision from its capabilities, then a
    // create carrying the asks that decision named.
    let first = match super::hls::plan_source_start_rehearsal(
        state,
        file_id,
        client.caps(),
        create_body(client, None, position),
    )
    .await
    {
        Ok(prepared) => prepared,
        Err(error) => return Ok(refused_plan(plan_refusal(&error))),
    };
    let decision = first.decision().decision.clone();
    if decision.method == PlaybackMethod::Transcode {
        return Ok(line(
            Some(first.file()),
            file_id,
            client,
            position,
            serde_json::json!({
                "verdict": "not_applicable",
                "stage": "qualifier.plan",
                "reason": "decision_transcode",
                "delivered_dynamic_range": decision.delivered_dynamic_range,
            }),
        ));
    }
    let prepared = if decision.transcode_audio || decision.preserve_dolby_vision {
        match super::hls::plan_source_start_rehearsal(
            state,
            file_id,
            client.caps(),
            create_body(client, Some(&decision), position),
        )
        .await
        {
            Ok(prepared) => prepared,
            Err(error) => return Ok(refused_plan(plan_refusal(&error))),
        }
    } else {
        first
    };
    // The observed copy engine is Unix-only, as the Source start is.
    #[cfg(not(unix))]
    {
        let _ = (admission, stop);
        return Ok(line(
            Some(prepared.file()),
            file_id,
            client,
            position,
            serde_json::json!({
                "verdict": "not_applicable",
                "stage": "qualifier.plan",
                "reason": "source_platform_unsupported",
            }),
        ));
    }
    #[cfg(unix)]
    {
        use crate::transcode::source_actor::StartRehearsalVerdict;
        // The web prepare owner has 20 seconds (web/player/measurements.js). The Receiver preserves already-owned
        // work through the normal re-post grace.
        let viewer_budget = client.transport.map(|_| std::time::Duration::from_secs(20));
        let window = viewer_budget.map(|budget| {
            let clock = crate::media_pool::CreateStartupBudget::new(
                budget.saturating_sub(client_started.elapsed()).as_millis() as u64,
            );
            let owner_end = clock.owner_window(
                tokio::time::Instant::from_std(
                    client_started + budget + super::hls::OWNED_CREATE_REPOST_GRACE,
                ),
                super::hls::OWNED_CREATE_REPOST_GRACE,
            );
            (client_started + budget, owner_end.into_std())
        });
        let report = state
            .transcode
            .rehearse_source_growing_start(
                &prepared,
                Arc::clone(admission),
                stop,
                client_started,
                window,
            )
            .await;
        let ended = matches!(
            report.verdict,
            StartRehearsalVerdict::Yielded
                | StartRehearsalVerdict::Stopped
                | StartRehearsalVerdict::RigLimited
        );
        let mut fields = serde_json::to_value(&report).expect("a rehearsal report serializes");
        fields["delivered_dynamic_range"] = decision.delivered_dynamic_range.into();
        fields["case_wall_ms"] = (client_started.elapsed().as_millis() as u64).into();
        let line = line(Some(prepared.file()), file_id, client, position, fields);
        if ended {
            Err(line)
        } else {
            Ok(line)
        }
    }
}

async fn files_of(state: &AppState, start: &StartRun) -> Result<Vec<i64>, ApiError> {
    let mut ids = std::collections::BTreeSet::new();
    if let Some(library_id) = start.library_id {
        for (file_id, _) in state.store.library_file_paths(library_id).await? {
            if start.scope == Scope::Hdr {
                let Some(file) = state.store.get_file(file_id).await? else {
                    continue;
                };
                if !is_hdr(&file) {
                    continue;
                }
            }
            ids.insert(file_id);
        }
    }
    ids.extend(start.file_ids.iter().copied());
    let from = start.from_file_id.unwrap_or(i64::MIN);
    Ok(ids.into_iter().filter(|id| *id >= from).collect())
}

async fn execute(
    state: AppState,
    files: Vec<i64>,
    cases: Vec<(&'static QualifierClient, f64)>,
    stop: CancellationToken,
) {
    let mut end = "finished";
    'files: for &file_id in &files {
        // The node's background turn for this title, in the lane's queue
        // behind any index or scan pass; refused while playback holds the
        // node, which ends the run.
        let admission = tokio::select! {
            admission = state.transcode.admit_fragment_queued() => admission,
            () = stop.cancelled() => None,
        };
        let Some(admission) = admission.map(Arc::new) else {
            end = if stop.is_cancelled() {
                "stopped"
            } else {
                "yielded"
            };
            run().next_file_id = Some(file_id);
            break;
        };
        for &(client, position) in &cases {
            match qualify(&state, file_id, client, &admission, position, &stop).await {
                Ok(line) => run().lines.push(line),
                Err(line) => {
                    end = match line["verdict"].as_str() {
                        Some("rig_limited") => "rig_limited",
                        Some("stopped") => "stopped",
                        _ => "yielded",
                    };
                    let mut run = run();
                    run.lines.push(line);
                    run.next_file_id = Some(file_id);
                    break 'files;
                }
            }
        }
        run().files_done += 1;
    }
    let mut run = run();
    run.state = end;
    run.ended_at_ms = Some(crate::state::clock_ms());
    run.stop = None;
}

#[derive(Deserialize)]
pub struct Cursor {
    run_id: Option<uuid::Uuid>,
    /// Lines already read: the previous answer's `next`.
    #[serde(default)]
    after: usize,
}

/// GET /api/v1/analysis/shared-start — the run on this node and its lines
/// after `?after=`.
pub async fn status(
    _admin: AdminUser,
    State(state): State<AppState>,
    Query(cursor): Query<Cursor>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let run = run();
    run.check_id(cursor.run_id)?;
    Ok(Json(run.snapshot(&state.node_id, cursor.after)))
}

/// POST /api/v1/analysis/shared-start — start a run on this node. 202 with
/// the snapshot; 409 while one is running.
pub async fn start(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(body): Json<StartRun>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let clients: Vec<&'static QualifierClient> = if body.clients.is_empty() {
        CLIENTS.iter().collect::<Vec<_>>()
    } else {
        body.clients
            .iter()
            .map(|name| {
                CLIENTS
                    .iter()
                    .find(|client| client.name == name)
                    .ok_or_else(|| ApiError::BadRequest(format!("unknown client {name}")))
            })
            .collect::<Result<_, _>>()?
    };
    if body.library_id.is_none() && body.file_ids.is_empty() {
        return Err(ApiError::BadRequest(
            "name a library_id or file_ids to qualify".into(),
        ));
    }
    if run().state == "running" {
        return Err(ApiError::Conflict(
            "a shared-start qualification is already running".into(),
        ));
    }
    let files = files_of(&state, &body).await?;
    if files.is_empty() {
        return Err(ApiError::BadRequest(
            "the qualification selects no files".into(),
        ));
    }
    let mut positions = body.positions;
    if positions
        .iter()
        .any(|position| !position.is_finite() || *position < 0.0)
    {
        return Err(ApiError::BadRequest(
            "positions must be finite and nonnegative".into(),
        ));
    }
    if positions.is_empty() {
        positions.push(0.0);
    }
    positions.sort_by(f64::total_cmp);
    positions.dedup();
    let cases = clients
        .into_iter()
        .flat_map(|client| {
            positions
                .iter()
                .copied()
                .map(move |position| (client, position))
        })
        .collect();
    let stop = CancellationToken::new();
    let id = uuid::Uuid::new_v4();
    let accepted = {
        let mut run = run();
        // Decided again under the lock the claim is made under.
        if run.state == "running" {
            return Err(ApiError::Conflict(
                "a shared-start qualification is already running".into(),
            ));
        }
        *run = Run {
            id: Some(id),
            state: "running",
            started_at_ms: crate::state::clock_ms(),
            files_total: files.len(),
            stop: Some(stop.clone()),
            ..Run::default()
        };
        run.snapshot(&state.node_id, 0)
    };
    let task_state = state.clone();
    tokio::spawn(async move {
        // The claim is released however the run ends, a panic included.
        struct Release(uuid::Uuid);
        impl Drop for Release {
            fn drop(&mut self) {
                run().fail_if_running(self.0, crate::state::clock_ms());
            }
        }
        let _release = Release(id);
        execute(task_state, files, cases, stop).await;
    });
    Ok((StatusCode::ACCEPTED, Json(accepted)))
}

/// POST /api/v1/analysis/shared-start/stop — stop the running run. Its
/// children are retired and joined before it reports `stopped`.
pub async fn stop(
    _admin: AdminUser,
    State(state): State<AppState>,
    Query(cursor): Query<Cursor>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let run = run();
    run.check_id(cursor.run_id)?;
    if let Some(stop) = run.stop.as_ref() {
        stop.cancel();
    }
    Ok(Json(run.snapshot(&state.node_id, usize::MAX)))
}

#[cfg(test)]
#[path = "shared_start_qualifier/tests.rs"]
mod tests;
