use super::*;

use std::cell::RefCell;

use crate::http::error::ApiErrorCode;

/// Every route template under `/hls/{session}`, by method, and whether a
/// request for it is a read of a session that already exists.
///
/// The list is the classification, not a pattern: a route added under
/// `/hls/{session}` that is missing here fails
/// `every_hls_session_route_is_classified`, so it has to be placed
/// explicitly. Templates are matched on axum's `MatchedPath`, never on a
/// `/hls/` substring, so Live TV and every other family whose outage budget
/// is not `TranscodeManager`'s is never mistaken for one of these.
///
/// `true` marks a read of an existing session's playlist, object or status.
/// `false` marks a request that must keep failing fast while the node is
/// fenced: a control handler must never run twice, and a delete is not a
/// playback read.
pub(crate) const HLS_SESSION_ROUTES: &[(&str, &str, bool)] = &[
    ("GET", "/hls/{session}/master.m3u8", true),
    ("GET", "/hls/{session}/index.m3u8", true),
    ("GET", "/hls/{session}/video.m3u8", true),
    ("GET", "/hls/{session}/prepared-video.m3u8", true),
    ("GET", "/hls/{session}/subs/{index}/index.m3u8", true),
    ("GET", "/hls/{session}/subs/{index}/{segment}", true),
    ("GET", "/hls/{session}/status", true),
    ("GET", "/hls/{session}/quality-family", true),
    ("GET", "/hls/{session}/speaker-atmos/{track}", true),
    (
        "GET",
        "/hls/{session}/speaker-atmos/{track}/{version}",
        true,
    ),
    ("GET", "/hls/{session}/{segment}", true),
    (
        "GET",
        "/hls/{session}/{role}/{rendition}/{kind}/{object}",
        true,
    ),
    ("GET", "/hls/{session}/{role}/{rendition}/index.m3u8", true),
    ("POST", "/hls/{session}/control", false),
    ("POST", "/hls/{session}/quality-control", false),
    ("POST", "/hls/{session}/quality-schedule", false),
    ("POST", "/hls/{session}/retain-output", false),
    ("DELETE", "/hls/{session}", false),
];

/// One request on an `/hls/{session}` route, as the serving gate sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HlsSessionRoute {
    pub(crate) template: &'static str,
    /// A read of an existing session that may wait out a short outage.
    pub(crate) existing_session_read: bool,
}

/// Classify one matched route. `None` for everything that is not an
/// `/hls/{session}` route, including every Live TV and session-create path.
pub(crate) fn hls_session_route(method: &str, matched_path: &str) -> Option<HlsSessionRoute> {
    let template = matched_path.strip_prefix("/api/v1").unwrap_or(matched_path);
    // axum answers HEAD on a GET route; it is the same read.
    let method = if method == "HEAD" { "GET" } else { method };
    HLS_SESSION_ROUTES
        .iter()
        .find(|(route_method, route, _)| *route_method == method && *route == template)
        .map(|(_, route, held)| HlsSessionRoute {
            template: route,
            existing_session_read: *held,
        })
}

/// The session capability in an `/hls/{session}/...` path, for the log only.
pub(crate) fn hls_session_id(path: &str) -> Option<&str> {
    let (_, rest) = path.split_once("/hls/")?;
    rest.split('/').next().filter(|session| !session.is_empty())
}

/// What the request's handler learned about who owns the bytes it tried to
/// publish. Recorded while the request runs, read once it has an answer.
#[derive(Default)]
struct ResponseContext {
    owner_kind: Option<&'static str>,
    producer_attempt: Option<u64>,
    relayed_to: Option<String>,
    control_route_failure: Option<&'static str>,
    control_store_error_class: Option<&'static str>,
    control_error_file: Option<&'static str>,
    control_error_line: Option<u32>,
}

tokio::task_local! {
    static RESPONSE_CONTEXT: RefCell<ResponseContext>;
}

/// Record the exact owner a response is being authorized against. A no-op
/// outside an observed request (relay workers, tests that call handlers
/// directly).
pub(crate) fn note_response_owner(owner: &crate::transcode::MediaResponseOwner) {
    let (kind, attempt) = owner.log_identity();
    note_owner_identity(kind, attempt);
}

fn note_owner_identity(kind: &'static str, attempt: Option<u64>) {
    let _ = RESPONSE_CONTEXT.try_with(|context| {
        let mut context = context.borrow_mut();
        context.owner_kind = Some(kind);
        context.producer_attempt = attempt;
    });
}

/// Record that this request's answer came from another node.
pub(crate) fn note_relay(owner_node_id: &str) {
    let _ = RESPONSE_CONTEXT.try_with(|context| {
        context.borrow_mut().relayed_to = Some(owner_node_id.to_owned());
    });
}

/// Retain bounded route provenance for the existing response failure event.
pub(crate) fn note_control_route_failure(error: &crate::media_sessions::ControlRouteError) {
    let _ = RESPONSE_CONTEXT.try_with(|context| {
        let mut context = context.borrow_mut();
        context.control_route_failure = Some(error.stage());
        context.control_store_error_class = error.store_error_class();
    });
}

/// Compiler locations can contain an absolute checkout prefix. Emit only
/// source paths below this crate, never a build host's directory names.
pub(crate) fn note_control_error_origin(location: &'static std::panic::Location<'static>) {
    let file = location.file();
    let relative = file
        .strip_prefix("crates/plurxd-http/src/")
        .or_else(|| {
            file.split_once("/crates/plurxd-http/src/")
                .map(|(_, suffix)| suffix)
        })
        .or_else(|| file.strip_prefix("src/"));
    let Some(relative) = relative.filter(|path| !path.split('/').any(|part| part == "..")) else {
        return;
    };
    let _ = RESPONSE_CONTEXT.try_with(|context| {
        let mut context = context.borrow_mut();
        context.control_error_file = Some(relative);
        context.control_error_line = Some(location.line());
    });
}

/// Hold a read of an existing session that arrived while this node is
/// fenced until `TranscodeManager::serving_fence_loop` resolves the outage.
///
/// Returns as soon as authority is held, so the request then runs exactly as
/// a fresh arrival: through the gate, the relay check and its handler, with
/// every admission made against the generation that came back. If the
/// outage expires, the manager is gone or the hold's own bound passes, it
/// returns with the node still fenced and the gate answers the
/// `serving_fenced` 503 it answers today.
///
/// The hold is read-only: it never creates a `SessionGrace`, so dropping the
/// request cannot spend or reset the outage budget the manager owns, and a
/// node that keeps flapping is accounted for once, there. It is bounded by
/// [`crate::serving_fence::SERVING_FENCE_SESSION_GRACE`] from arrival and by
/// the outage's own `expires_at`. A relayed read also inherits the original
/// ingress deadline.
pub(crate) async fn hold_for_outage_resolution(
    state: &AppState,
    request_deadline: Option<Instant>,
) {
    let grace_deadline =
        tokio::time::Instant::now().into_std() + crate::serving_fence::SERVING_FENCE_SESSION_GRACE;
    let deadline = request_deadline.map_or(grace_deadline, |deadline| deadline.min(grace_deadline));
    while let Some(baseline) = state.cluster.authority().outage_baseline() {
        match state
            .transcode
            .wait_for_outage_resolution(baseline, deadline)
            .await
        {
            // Authority came back; check again, since it may already have
            // been lost again, which is a new outage after a newer baseline.
            crate::serving_fence::OutageWait::Recovered => {}
            crate::serving_fence::OutageWait::Expired
            | crate::serving_fence::OutageWait::TimedOut => return,
        }
    }
}

/// Run one session-create attempt, and once more when this node's serving
/// authority was lost while it ran and the attempt was refused for it.
///
/// A create is one admission: it takes the serving generation at arrival and
/// every placement, pin and publication step refuses itself once that
/// generation has moved, even when authority is back a few hundred
/// milliseconds later. That refusal is right for the attempt, since nothing
/// admitted under one generation may commit under the next, and its armed
/// guards stop the worker it started and fail its claim. What was wrong was
/// answering the viewer with it: the outage the running sessions sat out
/// inside [`crate::serving_fence::SERVING_FENCE_SESSION_GRACE`] reached the
/// one request that was mid-create as a 503.
///
/// So the refused attempt is followed, as [`hold_for_outage_resolution`]
/// does for reads, by a read-only wait for the manager to resolve the
/// outage, and then by one fresh attempt that admits under the generation
/// that came back. A create that reaches here inside a loss the router did
/// not see yet (the pending-loss window, before the generation moves) waits
/// the same way before its first attempt. A client-keyed claim re-acquires
/// its failed row under a new incarnation, or joins the first incarnation
/// until that row's settlement lands, so the claim keeps one owner; an
/// unkeyed create claims under its new incarnation, exactly as a client's
/// own re-post would.
///
/// Before it waits, the create forgets everything the refused attempt set
/// for itself ([`crate::media_pool::begin_create_readmission`]): that
/// attempt's claim is settled, so the create is again the viewer's request,
/// cancelled with it and bounded by its allowance, and the next attempt
/// plans, re-plans after a stale view, and spends advisory time as a fresh
/// arrival would. The wait is bounded by the grace and by that allowance. An
/// outage that is still out when either runs out, or a second refusal, is the
/// create's answer as before; authority that is already back, however the
/// outage ended, makes the next admission valid. One re-admission per
/// request, never a loop.
///
/// Only refusals that name the cluster changing under the start qualify (a
/// codeless 503, `media_owner_transition`, `serving_fenced`), and only when
/// authority was lost after the attempt began (observed here, just before
/// the attempt's own admission, so a flap between the two costs at most this
/// one extra attempt): an ordinary refusal is answered unchanged.
pub async fn readmit_create_once_after_outage<T, F, Fut>(
    authority: &crate::serving_fence::ServingAuthority,
    transcode: &crate::transcode::TranscodeManager,
    mut attempt: F,
) -> Result<T, ApiError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, ApiError>>,
{
    let admitted = match authority.admit_or_outage_baseline() {
        Ok(generation) => generation,
        // Inside a loss already: the attempt's own admission would refuse.
        // Wait for it once; whatever the outage ends in, the attempt decides.
        Err(_) => {
            wait_out_create_outage(authority, transcode).await;
            return attempt().await;
        }
    };
    let refusal = match attempt().await {
        Err(error) => error,
        answer => return answer,
    };
    let names_cluster_change = matches!(refusal, ApiError::ServiceUnavailable(_))
        || matches!(
            refusal.code(),
            Some("media_owner_transition" | "serving_fenced")
        );
    let lost_since_admission =
        authority.outage_baseline().is_some() || authority.state().authority_lost_since(admitted);
    if !names_cluster_change || !lost_since_admission {
        return Err(refusal);
    }
    if !crate::media_pool::begin_create_readmission()
        || !wait_out_create_outage(authority, transcode).await
    {
        return Err(refusal);
    }
    tracing::info!(
        target: "plurxd::http::hls",
        admitted_loss_generation = admitted,
        loss_generation = authority.state().loss_generation,
        refusal = refusal.code().unwrap_or("untyped"),
        "serving authority returned within the session grace; re-admitting the create once"
    );
    attempt().await
}

/// Wait, read-only, until this node holds serving authority again, bounded by
/// the session grace and the create's work deadline. `false` when the outage
/// expired, the manager is gone or the bound passed first.
async fn wait_out_create_outage(
    authority: &crate::serving_fence::ServingAuthority,
    transcode: &crate::transcode::TranscodeManager,
) -> bool {
    let deadline =
        crate::media_pool::create_stage_deadline(crate::serving_fence::SERVING_FENCE_SESSION_GRACE)
            .into_std();
    while let Some(baseline) = authority.outage_baseline() {
        match transcode
            .wait_for_outage_resolution(baseline, deadline)
            .await
        {
            // Check again: a recovery already superseded by a new loss is a
            // newer outage, after a newer baseline.
            crate::serving_fence::OutageWait::Recovered => {}
            crate::serving_fence::OutageWait::Expired
            | crate::serving_fence::OutageWait::TimedOut => return false,
        }
    }
    true
}

/// Run one `/hls/{session}` request and, when it fails in a way a player
/// treats as fatal, log the refusal with what is needed to attribute it: the
/// typed code, the serving loss generation at arrival and at answer, the
/// owner kind and exact producer attempt the handler authorized against, and
/// whether the answer was relayed.
///
/// Unthrottled on purpose: these are the client-visible failures a fleet
/// proof has to correlate one by one, and their rate is bounded by the
/// players asking.
pub(crate) async fn observe_hls_session_response(
    authority: crate::serving_fence::ServingAuthority,
    route: HlsSessionRoute,
    path: &str,
    run: impl std::future::Future<Output = Response>,
) -> Response {
    let started_at = Instant::now();
    let arrival = authority.state();
    let (response, context) = RESPONSE_CONTEXT
        .scope(RefCell::new(ResponseContext::default()), async {
            let response = run.await;
            let context =
                RESPONSE_CONTEXT.with(|context| std::mem::take(&mut *context.borrow_mut()));
            (response, context)
        })
        .await;
    let status = response.status();
    if status.is_server_error() || status == StatusCode::GONE {
        let answered = authority.state();
        let session = hls_session_id(path).map(crate::transcode::session_log_id);
        tracing::warn!(
            target: "plurxd::http::hls",
            route = route.template,
            status = status.as_u16(),
            code = response
                .extensions()
                .get::<ApiErrorCode>()
                .map_or("untyped", |code| code.code()),
            session = session.as_deref().unwrap_or("unknown"),
            arrival_loss_generation = arrival.loss_generation,
            arrival_ready = arrival.ready,
            loss_generation = answered.loss_generation,
            ready = answered.ready,
            owner_kind = context.owner_kind.unwrap_or("none"),
            producer_attempt = context.producer_attempt,
            relayed_to = context.relayed_to.as_deref(),
            control_route_failure = context.control_route_failure,
            control_store_error_class = context.control_store_error_class,
            control_error_file = context.control_error_file,
            control_error_line = context.control_error_line,
            latency_ms = started_at.elapsed().as_millis() as u64,
            "playback response failed"
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every route registered under `/hls/{session}` is in the table, so a
    /// new one cannot silently inherit either behaviour.
    ///
    /// Axum exposes no route listing, so this reads every product source
    /// under `http/` (sub-routers such as the shared-receiver ones are merged
    /// from other files) and collects the template of each `.route(` call.
    #[test]
    fn every_hls_session_route_is_classified() {
        fn sources(dir: &std::path::Path, into: &mut Vec<(std::path::PathBuf, String)>) {
            for entry in std::fs::read_dir(dir).expect("read http/") {
                let path = entry.expect("dir entry").path();
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                if path.is_dir() {
                    if name != "tests" {
                        sources(&path, into);
                    }
                } else if name.ends_with(".rs")
                    && !name.ends_with("tests.rs")
                    && !name.contains("fixture")
                {
                    let text = std::fs::read_to_string(&path).expect("read source");
                    into.push((path, text));
                }
            }
        }
        let http = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/http");
        let mut files = Vec::new();
        sources(&http, &mut files);
        assert!(
            files.len() > 20,
            "the scan must read the http/ tree, found {} files",
            files.len()
        );
        let mut registered = Vec::new();
        let mut routes_seen = 0usize;
        for (path, text) in &files {
            for (index, _) in text.match_indices(".route(") {
                let rest = text[index + ".route(".len()..].trim_start();
                let Some(literal) = rest.strip_prefix('"') else {
                    continue;
                };
                let template = &literal[..literal.find('"').expect("closing quote")];
                routes_seen += 1;
                let template = template.strip_prefix("/api/v1").unwrap_or(template);
                if template.starts_with("/hls/{session}") {
                    registered.push((path.clone(), template.to_owned()));
                }
            }
        }
        assert!(
            routes_seen > 100 && registered.len() >= 14,
            "the scan must actually find the routes: {routes_seen} routes, \
             hls session routes {registered:?}"
        );
        for (path, template) in registered {
            assert!(
                HLS_SESSION_ROUTES
                    .iter()
                    .any(|(_, route, _)| *route == template),
                "{template} is registered under /hls/{{session}} in {} but not classified in \
                 HLS_SESSION_ROUTES",
                path.display()
            );
        }
    }

    #[test]
    fn only_existing_session_reads_are_held_and_live_tv_is_never_matched() {
        let held = |method, path| {
            hls_session_route(method, path).is_some_and(|route| route.existing_session_read)
        };
        assert!(held("GET", "/api/v1/hls/{session}/{segment}"));
        assert!(held("HEAD", "/api/v1/hls/{session}/{segment}"));
        assert!(held("GET", "/api/v1/hls/{session}/subs/{index}/{segment}"));
        assert!(held(
            "GET",
            "/api/v1/hls/{session}/{role}/{rendition}/{kind}/{object}"
        ));
        assert!(held("GET", "/hls/{session}/master.m3u8"));
        assert!(!held("POST", "/api/v1/hls/{session}/control"));
        assert!(!held("DELETE", "/api/v1/hls/{session}"));
        assert!(hls_session_route("POST", "/api/v1/hls/sessions").is_none());
        assert!(hls_session_route("GET", "/api/v1/files/{id}/hls/start").is_none());
        assert!(hls_session_route("GET", "/api/v1/live-tv/sessions/{session}/{segment}").is_none());
    }

    /// M0: a refusal a player treats as fatal is logged with its typed code,
    /// the loss generation it arrived and was answered under, the exact owner
    /// the handler authorized against, and the node that answered it.
    #[tokio::test]
    async fn a_failed_hls_session_response_logs_code_generation_owner_and_relay() {
        use plurx_core::cluster::migration::status::ReplicationMonitor;
        let buffer = Arc::new(crate::logbuf::LogBuffer::new(16));
        let _capture = crate::logbuf::capture_for_test(&buffer);
        let fence =
            crate::serving_fence::ServingFence::new(ReplicationMonitor::sqlite().metrics_handle());
        fence.validation_set_ready(false).await;
        let route = hls_session_route("GET", "/api/v1/hls/{session}/{segment}").expect("route");
        let response = observe_hls_session_response(
            fence.authority(),
            route,
            "/api/v1/hls/abc/seg00277.m4s",
            async {
                note_owner_identity("rolling", Some(7));
                note_relay("node-b");
                ApiError::typed(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "response_state_changed",
                    "changed",
                )
                .into_response()
            },
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let lines = buffer.tail("trace", 16);
        let line = lines
            .iter()
            .find(|entry| entry.message.contains("playback response failed"))
            .unwrap_or_else(|| panic!("no failure line in {lines:?}"));
        for field in [
            "route=\"/hls/{session}/{segment}\"",
            "status=503",
            "code=\"response_state_changed\"",
            "arrival_loss_generation=1",
            "loss_generation=1",
            "ready=false",
            "owner_kind=\"rolling\"",
            "producer_attempt=7",
            "relayed_to=\"node-b\"",
        ] {
            assert!(
                line.message.contains(field),
                "{field} missing from {}",
                line.message
            );
        }
        assert!(
            !line.message.contains("abc"),
            "the session capability is never logged: {}",
            line.message
        );

        // A success is not logged at all.
        let ok =
            observe_hls_session_response(fence.authority(), route, "/api/v1/hls/abc/x", async {
                StatusCode::OK.into_response()
            })
            .await;
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(
            buffer
                .tail("trace", 16)
                .iter()
                .filter(|entry| entry.message.contains("playback response failed"))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn control_backend_failure_logs_only_bounded_store_class_and_callsite() {
        use plurx_core::cluster::migration::status::ReplicationMonitor;
        let buffer = Arc::new(crate::logbuf::LogBuffer::new(16));
        let _capture = crate::logbuf::capture_for_test(&buffer);
        let fence =
            crate::serving_fence::ServingFence::new(ReplicationMonitor::sqlite().metrics_handle());
        let route = hls_session_route("POST", "/api/v1/hls/{session}/control").expect("route");
        let response = observe_hls_session_response(
            fence.authority(),
            route,
            "/api/v1/hls/secret/control",
            async {
                let error = crate::media_sessions::ControlRouteError::Store(
                    plurx_core::error::StoreError::Database("secret backend details".into()),
                );
                note_control_route_failure(&error);
                super::super::control::control_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "control_unavailable",
                    "unavailable",
                    None,
                    None,
                    Some(500),
                    None,
                )
            },
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let lines = buffer.tail("trace", 16);
        let message = &lines
            .iter()
            .find(|line| line.message.contains("playback response failed"))
            .expect("failure event")
            .message;
        for field in [
            "control_route_failure=\"store_error\"",
            "control_store_error_class=\"database\"",
            "code=\"control_unavailable\"",
            "control_error_file=\"http/hls/fence.rs\"",
            "control_error_line=",
        ] {
            assert!(message.contains(field), "{field} missing from {message}");
        }
        assert!(
            !message.contains("secret"),
            "never log backend payload or capability"
        );
    }

    #[test]
    fn the_session_id_is_read_from_the_path() {
        assert_eq!(hls_session_id("/api/v1/hls/abc/seg00001.m4s"), Some("abc"));
        assert_eq!(hls_session_id("/api/v1/hls/"), None);
        assert_eq!(hls_session_id("/api/v1/files/1"), None);
    }
}
