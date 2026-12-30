//! Local, operator-selected playback evidence. Never fed into viewer projections,
//! ownership decisions, peer fanout or support delivery.
use super::*;
use plurx_core::{
    domain::PlaybackEventQuery,
    store::{keys, Store},
};

const HOUR: i64 = 3_600_000;
const CONTEXT: i64 = 120_000;
const ROW_LIMIT: i64 = 2000;
const EVENT_LIMIT: usize = 600;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    from_ms: i64,
    to_ms: i64,
}

pub(super) fn server_row(user: i64, at: i64, event: &Event) -> Option<PlaybackEvent> {
    let label = event.facts.get("correlation")?.as_str()?;
    Some(PlaybackEvent {
        at_unix_ms: at,
        user_id: Some(user),
        session_id: Some(label.to_owned()),
        event: HISTORY_EVENT.into(),
        extra: Some(serde_json::to_string(event).ok()?),
        ..Default::default()
    })
}

/// Derive only coarse, closed labels. The build and UA can both be client input.
fn device(row: &PlaybackEvent) -> &'static str {
    let extra = row
        .extra
        .as_deref()
        .filter(|s| s.len() <= 8192)
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
    let name = extra
        .as_ref()
        .and_then(|v| v.get("client_build"))
        .and_then(|s| s.as_str())
        .or(row.ua.as_deref())
        .unwrap_or_default();
    match name
        .split('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "tvos" | "appletv" | "apple tv" => "Apple TV",
        "ios" | "ipados" | "macos" | "apple avplayer" => "Apple",
        "android" | "android_tv" | "androidtv" => "Android",
        "web" | "browser" => "Web",
        _ => "Unknown",
    }
}

#[derive(Serialize, Default)]
struct Incident {
    device: &'static str,
    events: Vec<Event>,
    #[serde(skip)]
    in_window: bool,
    #[serde(skip)]
    viewer: Option<i64>,
    #[serde(skip)]
    conflict: bool,
}

fn project(rows: Vec<PlaybackEvent>, window: &Window, now: i64, floor: i64) -> serde_json::Value {
    let clipped = rows.len() >= ROW_LIMIT as usize;
    let mut groups = BTreeMap::<String, Incident>::new();
    let mut count = 0;
    let mut truncated = clipped;
    let run = uuid::Uuid::new_v4().to_string();
    for row in rows.into_iter().rev() {
        let Some(label) = row
            .session_id
            .as_ref()
            .filter(|id| valid_labels(Some(id), &[]))
        else {
            continue;
        };
        let at = row.at_unix_ms;
        if at < floor.max(window.from_ms - CONTEXT)
            || at >= window.to_ms.saturating_add(CONTEXT).min(now + 1)
        {
            continue;
        }
        let event = if row.event == HISTORY_EVENT {
            let Some(e) = row
                .extra
                .as_deref()
                .and_then(|s| Event::decode(s.as_bytes()).ok())
            else {
                continue;
            };
            if e.utc != date(at)
                || e.facts.get("correlation").and_then(|v| v.as_str()) != Some(label)
                || !matches!(
                    (e.domain.as_str(), e.kind.as_str()),
                    ("producer", "state" | "terminal") | ("network", "request")
                )
            {
                continue;
            }
            e
        } else {
            // Re-project legacy rows. Client event names and text are untrusted.
            let state = match row.event.as_str() {
                "session_start" | "start_attempt" => "starting",
                "start_presented" | "ttff" => "playing",
                "stall" => "stalled",
                "stall_recovery" | "stall_end" => "recovered",
                "session_end" => "stopped",
                _ => continue,
            };
            let mut facts = BTreeMap::from([
                ("state".into(), state.into()),
                ("correlation".into(), label.clone().into()),
            ]);
            if row.event == "session_end" && row.user_id.is_none() {
                let reason = match row.reason.as_deref() {
                    Some("client_released") => Some("deleted"),
                    Some("killed") => Some("admin_stop"),
                    Some("file_replaced") => Some("replaced"),
                    other => other,
                };
                facts.insert("terminal_cause".into(), terminal_cause(reason).into());
            }
            Event {
                run_id: run.clone(),
                sequence: row.id.to_string(),
                utc: date(at),
                elapsed_ms: 0,
                domain: "producer".into(),
                kind: if state == "stopped" {
                    "terminal"
                } else {
                    "state"
                }
                .into(),
                facts,
            }
        };
        if event.validate().is_err() {
            truncated = true;
            continue;
        }
        if count >= EVENT_LIMIT {
            truncated = true;
            break;
        }
        let group = groups.entry(label.to_owned()).or_insert_with(|| Incident {
            device: "Unknown",
            ..Default::default()
        });
        if let Some(id) = row.user_id {
            if group.viewer.replace(id).is_some_and(|old| old != id) {
                group.conflict = true;
            }
        }
        if row.event == "start_attempt" || group.device == "Unknown" {
            group.device = device(&row);
        }
        group.in_window |= (window.from_ms..window.to_ms).contains(&at);
        group.events.push(event);
        count += 1;
    }
    let conflicts = groups.values().any(|g| g.conflict);
    groups.retain(|_, g| g.in_window && !g.conflict);
    // Even a successful scan cannot prove that another node, a restart or a
    // dropped telemetry write left no gaps. Never advertise complete history.
    let coverage = if window.to_ms <= floor {
        "expired"
    } else if truncated {
        "overflow"
    } else if conflicts || window.from_ms - CONTEXT < floor || window.to_ms + CONTEXT > now {
        "partial"
    } else if groups.is_empty() {
        "empty"
    } else {
        "partial"
    };
    serde_json::json!({"coverage":coverage,"sessions":groups})
}

pub async fn incident_history(
    user: &User,
    store: &dyn Store,
    body: Bytes,
) -> Result<Response, StatusCode> {
    if !user.is_admin {
        return Err(StatusCode::FORBIDDEN);
    }
    let window: Window =
        serde_json::from_value(strict_json(&body, 1024).map_err(|_| StatusCode::BAD_REQUEST)?)
            .map_err(|_| StatusCode::BAD_REQUEST)?;
    let now = unix_ms();
    if window.from_ms <= 0
        || window.to_ms <= window.from_ms
        || window.to_ms > now + 60_000
        || window.to_ms - window.from_ms > HOUR / 2
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let days = store
        .get_setting(keys::TELEMETRY_RETAIN_DAYS)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(keys::TELEMETRY_RETAIN_DEFAULT_DAYS);
    if days <= 0 {
        return Ok(private(Json(
            serde_json::json!({"coverage":"disabled","sessions":{}}),
        )));
    }
    let floor = now - days.min(7) * 24 * HOUR;
    let rows = if window.to_ms <= floor {
        Vec::new()
    } else {
        store
            .playback_events(&PlaybackEventQuery {
                since_ms: Some(floor.max(window.from_ms - CONTEXT)),
                before_ms: Some((window.to_ms + CONTEXT).min(now + 1)),
                events: [
                    HISTORY_EVENT,
                    "session_start",
                    "start_attempt",
                    "start_presented",
                    "ttff",
                    "stall",
                    "stall_end",
                    "stall_recovery",
                    "session_end",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
                limit: ROW_LIMIT,
                ..Default::default()
            })
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    };
    Ok(private(Json(project(rows, &window, now, floor))))
}
