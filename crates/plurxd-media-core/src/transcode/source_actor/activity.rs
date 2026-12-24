//! What Activity shows of the sessions this node serves over a share.
//!
//! The Source registry is the one place that owns every shared session: an
//! indexed VOD, a range-bound growing copy and a direct play. The ordinary
//! delivery registries hold only the first of those, under placeholder names,
//! so the page's shared rows are projected from here.
use super::*;

/// How long an administrator's stop waits for the session to settle.
const SOURCE_STOP_WAIT: Duration = Duration::from_secs(20);

/// The title one shared session serves, fixed when its owner is registered.
#[derive(Clone, Copy)]
pub(super) struct SourceActivitySubject {
    file_id: i64,
    item_id: i64,
    library_id: Option<i64>,
    method: crate::delivery::Method,
    started_unix: i64,
}

impl SourceActivitySubject {
    pub(super) fn new(
        file: &plurx_core::domain::MediaFile,
        library: &plurx_core::sharing::SourceId,
        method: crate::delivery::Method,
    ) -> Self {
        Self {
            file_id: file.id,
            item_id: file.item_id,
            library_id: library.as_str().parse().ok(),
            method,
            started_unix: crate::fragment_index_cluster::unix_ms() / 1000,
        }
    }
}

/// How a shared session delivers, which decides what else can describe it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceSharedKind {
    /// Held by the VOD registry too, whose row carries the player's state.
    Vod,
    /// A range-bound copy, known only to its Source owner.
    Growing,
    /// Byte ranges of the original file, known only to its Source owner.
    Direct,
}

/// One published shared session. The viewer key is the receiver's pseudonym;
/// callers derive a display code from it and never forward it.
#[derive(Clone)]
pub struct SourceSharedActivity {
    /// `source-s-<sha256>`, one-way; what [`TranscodeManager::stop_source_session`] takes.
    pub stop_id: String,
    pub kind: SourceSharedKind,
    /// The one-way id of the VOD row this session also has.
    pub session_id: Option<String>,
    pub incarnation_id: uuid::Uuid,
    pub grant_id: uuid::Uuid,
    pub viewer_key: String,
    pub file_id: i64,
    pub item_id: i64,
    pub library_id: Option<i64>,
    pub method: crate::delivery::Method,
    pub started_unix: i64,
    /// Since the viewer last had a response open or, for a growing copy,
    /// last made contact. Zero while a response is open.
    pub idle: Duration,
    /// Why this is a processed upgrade, when it is one.
    pub upgrade: Option<String>,
}

pub(super) fn source_stop_id(assignment: &SourceDispatchAssignment) -> String {
    format!(
        "source-{}",
        crate::transcode::session_log_id(&assignment.binding().incarnation_id().to_string())
    )
}

impl SourceViewerPayload {
    fn shared_activity(&self, now: Instant) -> Option<SourceSharedActivity> {
        let plurx_core::playback_principal::PlaybackPrincipal::Sharing {
            grant_id,
            viewer_key,
        } = self.assignment.binding().principal()
        else {
            return None;
        };
        let current = self.state.lock().expect("Source worker state");
        let published =
            matches!(current.start, Some(Ok(_))) || matches!(current.direct_start, Some(Ok(_)));
        if !published || current.finished || current.retirement_requested {
            return None;
        }
        let since = |at: Instant| now.saturating_duration_since(at);
        let (kind, idle) = if self.direct {
            let last = current.direct_activity.max(current.last_body_closed);
            (SourceSharedKind::Direct, last.map_or(Duration::ZERO, since))
        } else {
            match &current.backing {
                #[cfg(unix)]
                SourceBacking::Growing(backing) => {
                    (SourceSharedKind::Growing, backing.idle_at(now))
                }
                _ => (SourceSharedKind::Vod, Duration::ZERO),
            }
        };
        Some(SourceSharedActivity {
            stop_id: source_stop_id(&self.assignment),
            kind,
            session_id: (kind == SourceSharedKind::Vod)
                .then(|| {
                    current
                        .planned_session
                        .as_deref()
                        .map(crate::transcode::session_log_id)
                })
                .flatten(),
            incarnation_id: self.assignment.binding().incarnation_id(),
            grant_id: *grant_id,
            viewer_key: viewer_key.as_str().to_owned(),
            file_id: self.subject.file_id,
            item_id: self.subject.item_id,
            library_id: self.subject.library_id,
            method: self.subject.method,
            started_unix: self.subject.started_unix,
            idle: if current.bodies > 0 {
                Duration::ZERO
            } else {
                idle
            },
            upgrade: current
                .processed_activity
                .as_ref()
                .map(|activity| activity.reason.clone()),
        })
    }
}

impl TranscodeManager {
    /// Every published shared session this node serves, newest first. An
    /// owner leaves the list as soon as its retirement is requested, not when
    /// its settlement finishes.
    pub fn source_shared_activities(&self) -> Vec<SourceSharedActivity> {
        let now = Instant::now();
        let owners = self
            .source_workers
            .entries
            .lock()
            .expect("Source workers")
            .clone();
        let mut out = owners
            .iter()
            .filter_map(|owner| owner.shared_activity(now))
            .collect::<Vec<_>>();
        out.sort_by(|left, right| {
            right
                .started_unix
                .cmp(&left.started_unix)
                .then(left.stop_id.cmp(&right.stop_id))
        });
        out
    }

    /// An administrator ends one shared session, whichever way it delivers.
    /// Its connections close rather than drain, and its durable row records
    /// the stop. `Ok(true)` means its physical work has settled.
    pub async fn stop_source_session(&self, id: &str) -> Result<bool, SourceWorkerError> {
        let owner = {
            let entries = self.source_workers.entries.lock().expect("Source workers");
            entries
                .iter()
                .find(|owner| {
                    source_stop_id(&owner.assignment) == id
                        && !owner.state.lock().expect("Source worker state").finished
                })
                .cloned()
        };
        let Some(owner) = owner else {
            return Ok(false);
        };
        {
            let mut current = owner.state.lock().expect("Source retirement cause");
            current.retirement_mode = crate::sharing_connection_custody::DriverCloseMode::Revoke;
            // One already ending on its own keeps the cause it has.
            current.admin_stopped |= !current.retirement_requested;
        }
        // The owner keeps settling on its own; only the administrator's wait ends.
        tokio::time::timeout(SOURCE_STOP_WAIT, SourceViewerActor(owner).retire())
            .await
            .map_err(|_| SourceWorkerError::Deadline)??;
        Ok(true)
    }
}
