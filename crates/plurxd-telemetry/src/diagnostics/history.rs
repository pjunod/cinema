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
    let mut pending = Vec::new();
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
        let mut event = if row.event == HISTORY_EVENT {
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
        // A projection has its own time base. Never expose a database key or
        // let a restart, a late batch or a same-second retry reorder a run.
        event.run_id.clone_from(&run);
        event.elapsed_ms = (at - window.from_ms + CONTEXT) as u32;
        pending.push((at, row.id, label.to_owned(), event));
    }
    let conflicts = groups.values().any(|g| g.conflict);
    groups.retain(|_, g| g.in_window && !g.conflict);
    // Resolve conflicts across the entire scan before applying the ZIP
    // budget. Prefer in-window rows over context, then replay in time order.
    pending.retain(|(_, _, label, _)| groups.contains_key(label));
    if pending.len() > EVENT_LIMIT {
        pending.sort_by_key(|(at, _, _, _)| !(window.from_ms..window.to_ms).contains(at));
        pending.truncate(EVENT_LIMIT);
        truncated = true;
    }
    pending.sort_by_key(|(at, id, _, _)| (*at, *id));
    for (index, (_, _, label, mut event)) in pending.into_iter().enumerate() {
        event.sequence = index.to_string();
        if let Some(group) = groups.get_mut(&label) {
            group.events.push(event);
        }
    }
    groups.retain(|_, g| !g.events.is_empty());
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

// Context preceding a dense incident cannot consume its quota, nor can a
// conflicting viewer hide beyond the response cap or an invalid sample.
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pressure_preserves_the_incident_and_checks_all_owners_before_export() {
        let now = unix_ms();
        let from = now - 36_000_000;
        let window = Window {
            from_ms: from,
            to_ms: from + 20_000,
        };
        let label = crate::session_correlation::session_log_id("archive-private-capability");
        let query = |rows| project(rows, &window, now, now - 86_400_000);
        let mut rows: Vec<_> = (0..=EVENT_LIMIT)
            .map(|n| PlaybackEvent {
                at_unix_ms: from - 50_000 + n as i64,
                event: "stall".to_string(),
                session_id: Some(label.clone()),
                user_id: Some(9),
                id: n as i64,
                ..Default::default()
            })
            .collect();
        rows.push(PlaybackEvent {
            at_unix_ms: from + 1_000,
            event: "session_end".into(),
            session_id: Some(label.clone()),
            reason: Some("CANARY".into()),
            ..Default::default()
        });
        rows.reverse();
        let archive = query(rows.clone());
        let events = archive["sessions"][&label]["events"]
            .as_array()
            .expect("diagnostic fixture");
        assert_eq!(archive["coverage"], "overflow");
        assert_eq!(events.len(), EVENT_LIMIT);
        assert_eq!(
            events.last().expect("diagnostic fixture")["facts"]["terminal_cause"],
            "unknown"
        );
        assert!(!archive.to_string().contains("CANARY"));
        for (n, row) in events.iter().enumerate() {
            assert_eq!(row["sequence"], n.to_string());
        }
        rows.insert(
            0,
            PlaybackEvent {
                user_id: Some(10),
                at_unix_ms: from + 2_000,
                event: "stall".into(),
                session_id: Some(label),
                ..Default::default()
            },
        );
        assert_eq!(query(rows)["sessions"], serde_json::json!({}));
    }
}
