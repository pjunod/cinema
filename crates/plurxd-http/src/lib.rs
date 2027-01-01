// Production children go through `process_control::spawn_job_owned`; see
// clippy.toml.
// Typed cluster capabilities deepen the existing source-worker Send proof.
// Keep the proof enforced; allow the compiler to traverse the full type graph.
#![recursion_limit = "256"]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod admission;
pub(crate) use plurxd_media_core::api_error;
pub(crate) use plurxd_media_core::availability;
#[cfg(test)]
#[path = "../../plurx-core/tests/support/queue_fixture.rs"]
mod queue_fixture;
// Reuse the exact Core fixture observer. The shared fixture exports helpers
// used by different packages; this test-only include has no production path.
#[cfg(test)]
use plurx_core as observer_core;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../plurx-core/tests/fixtures/startup_observer.rs"]
mod sharing_fixture_clock;
#[cfg(test)]
#[path = "../../plurxd/src/test_runtime.rs"]
mod test_runtime;
#[cfg(test)]
mod test_state;

pub(crate) use plurxd_media_core::ai_subtitles;
mod artifact_integrity;
mod background_jobs;
pub(crate) use plurxd_app::backup;
#[cfg(test)]
pub(crate) use plurxd_media_core::background_work;
#[cfg(not(test))]
pub(crate) use plurxd_media_core::cachekeep;
#[cfg(test)]
pub(crate) mod cachekeep {
    pub(crate) use plurxd_media_core::cachekeep::*;

    #[path = "scrub_tests.rs"]
    mod tests;
}
pub(crate) use plurxd_base::clock;
pub(crate) use plurxd_media_core::chapter_markers;
mod clock_offset;
pub(crate) use plurxd_cluster::cluster;
#[cfg(test)]
#[path = "cluster/census.rs"]
mod cluster_census;
mod cluster_feature_facts;
mod connection_link;
pub(crate) use plurxd_base::delivery;
pub(crate) use plurxd_cluster::cluster_features;
pub(crate) use plurxd_media::decoder_health;
pub(crate) use plurxd_media_core::copy_analysis;
pub(crate) use plurxd_media_core::copy_index_v3;
pub(crate) use plurxd_media_core::copyseg;
pub(crate) use plurxd_media_core::decode_facts;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod desktop_control;
#[cfg(not(test))]
pub(crate) use plurxd_media_core::diagnostics;
#[cfg(test)]
pub(crate) mod diagnostics {
    pub(crate) use plurxd_media_core::diagnostics::*;

    mod snapshot_lifecycle_tests;
}
pub(crate) use plurxd_media_core::dirs;
pub(crate) use plurxd_telemetry::diagnostics_delivery;
mod discovery;
mod disk_io;
pub(crate) use plurxd_media_core::dv_tools;
pub(crate) use plurxd_media_core::ffmpeg;
pub(crate) use plurxd_media_core::ffmpeg_support;
pub(crate) use plurxd_media_core::fragindex;
pub(crate) use plurxd_media_core::fragment_index_cluster;
pub(crate) use plurxd_media_core::hdr10plus_copy_serving;
pub(crate) use plurxd_media_core::hdr10plus_generation;
pub(crate) use plurxd_media_core::hevc_census;
pub mod http;
mod https;
pub use https::managed_certificate_pem;
pub(crate) use plurxd_base::job_lease;
mod job_manager;
pub(crate) use plurxd_app::library_search;
pub(crate) use plurxd_base::live_tv_delivery;
pub(crate) use plurxd_base::manifest_cache;
pub(crate) use plurxd_base::online_subtitles;
#[cfg(test)]
pub(crate) use plurxd_base::produce;
pub(crate) use plurxd_base::progress;
pub(crate) use plurxd_base::reader_formats;
pub(crate) use plurxd_base::redact;
pub(crate) use plurxd_media_core::live_tv;
pub(crate) use plurxd_media_core::logbuf;
pub(crate) use plurxd_media_core::macos_video;
#[cfg(not(test))]
pub(crate) use plurxd_media_core::media_pool;
#[cfg(test)]
pub(crate) mod media_pool {
    pub(crate) use plurxd_media_core::media_pool::*;

    #[path = "daemon_tests.rs"]
    mod tests;
}
#[cfg(not(test))]
pub(crate) use plurxd_media_core::media_sessions;
#[cfg(test)]
pub(crate) mod media_sessions {
    pub(crate) use plurxd_media_core::media_sessions::*;

    #[cfg(test)]
    mod tests {
        const ROUTE_GUARD_RELOCATED: bool = true;
        include!("../../../tests/support/media_session_route_read_guard.rs");
        include!("http/hls/media_session_refusal_tests.rs");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        include!("http/hls/media_session_restart_tests.rs");
    }
}
#[cfg(test)]
pub(crate) use plurxd_media_core::meter;
pub(crate) use plurxd_media_core::offline;
pub(crate) use plurxd_media_core::panics;
pub(crate) use plurxd_media_core::pgs_overlay;
pub(crate) use plurxd_media_core::pipeprobe;
mod playback_cache;
pub(crate) use plurxd_app::plex_account;
mod plex_source;
pub(crate) use plurxd_base::schedule;
pub(crate) use plurxd_base::seam_hooks;
pub(crate) use plurxd_cluster::serving_fence;
pub(crate) use plurxd_cluster::settings_changes;
pub(crate) use plurxd_media_core::process_control;
pub(crate) use plurxd_media_core::producer_spawn;
pub(crate) use plurxd_media_core::progressive;
pub(crate) use plurxd_media_core::renditiondir;
pub(crate) use plurxd_media_core::scratch_put;
pub(crate) use plurxd_media_core::scrub_previews;
pub(crate) use plurxd_media_core::shared_cache;
pub(crate) use plurxd_playback::playback_control;
pub(crate) use plurxd_telemetry::playstart;
mod sharing;
mod sharing_client;
#[cfg(not(test))]
pub(crate) use plurxd_media_core::sharing_connection_custody;
#[cfg(test)]
pub(crate) mod sharing_connection_custody {
    pub(crate) use plurxd_media_core::sharing_connection_custody::*;

    mod tests {
        include!("sharing_connection_custody/daemon_tests.rs");
    }
}
pub(crate) use sharing_connection_custody::SharingConnectionCancellation;
mod sharing_diagnosis;
mod sharing_first_viewer;
mod sharing_handoff;
mod sharing_host;
mod sharing_network;
mod sharing_node;
#[cfg(test)]
mod sharing_protocol_fixture;
mod sharing_route;
pub(crate) use plurxd_media_core::source_custody;
pub(crate) use plurxd_media_core::source_input;
pub(crate) use plurxd_media_core::source_probe;
mod state;
pub(crate) use plurxd_base::store_result;
pub(crate) use plurxd_media_core::still_picture;
pub(crate) use plurxd_media_core::storeprobe;
mod subtitle_downloads;
pub(crate) use plurxd_media::subtitle_names;
#[cfg(not(test))]
pub(crate) use plurxd_media_core::subtitle_models;
#[cfg(test)]
#[path = "subtitle_models/daemon_mount.rs"]
pub(crate) mod subtitle_models;
pub(crate) use plurxd_media_core::subtitle_ranges;
pub(crate) use plurxd_media_core::subtitle_ride_along;
pub(crate) use plurxd_media_core::subtitle_source;
pub(crate) use plurxd_media_core::subtitle_text_translation;
pub(crate) use plurxd_media_core::subtitle_transcription;
#[cfg(not(test))]
pub(crate) use plurxd_media_core::subtitle_translation;
#[cfg(test)]
#[path = "subtitle_translation/daemon_mount.rs"]
pub(crate) mod subtitle_translation;
mod subtitle_translation_app;
pub(crate) use plurxd_base::trakt;
#[cfg(not(test))]
pub(crate) use plurxd_media_core::subtitles;
#[cfg(test)]
#[path = "subtitles/daemon_mount.rs"]
pub(crate) mod subtitles;
pub(crate) use plurxd_media_core::system_info;
#[cfg(not(test))]
pub(crate) use plurxd_media_core::telemetry;
#[cfg(test)]
pub(crate) mod telemetry {
    pub(crate) use plurxd_media_core::telemetry::*;

    mod tests;
}
#[cfg(not(test))]
pub(crate) use plurxd_media_core::transcode;
#[cfg(test)]
#[path = "transcode_app.rs"]
pub(crate) mod transcode;
pub(crate) use plurxd_admission::waitpool;
pub(crate) use plurxd_app::watched;
pub(crate) use plurxd_media_core::transcoder_optimization;
pub(crate) use plurxd_media_core::vodencode;
pub(crate) use plurxd_media_core::vodserve;
pub(crate) use plurxd_version::version;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::extract::ConnectInfo;
use axum::http::Request;
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder as ConnectionBuilder;
use hyper_util::service::TowerToHyperService;
use plurx_core::config::Config;
use plurx_core::store::keys;
#[cfg(test)]
use plurx_core::store::SqliteStore;
use serde::Deserialize;

use crate::state::{AppState, SystemInfo};

#[cfg(test)]
#[path = "../../../tests/support/plurxd_test_tempdir.rs"]
mod s4_test_tempdir;
#[cfg(test)]
pub(crate) use s4_test_tempdir::{test_tempdir, test_tracing_default};

#[cfg(test)]
#[path = "../../../tests/support/plurxd_owned_loopback.rs"]
mod owned_loopback;
#[cfg(test)]
pub(crate) use owned_loopback::owned_loopback_config;

#[cfg(test)]
#[path = "../../plurxd-media-core/src/test_files.rs"]
mod test_files;
#[cfg(test)]
pub(crate) use test_files::test_temp_path;
#[cfg(all(test, unix))]
pub(crate) use test_files::write_test_executable;

fn media_session_deps(state: &AppState) -> media_sessions::MediaSessionDeps {
    media_sessions::MediaSessionDeps {
        store: Arc::clone(&state.store),
        media_sessions: Arc::clone(&state.media_sessions),
        transcode: Arc::clone(&state.transcode),
        node_id: state.node_id.clone(),
    }
}

fn media_session_takeover_placement(state: &AppState) -> Box<media_sessions::TakeoverPlacement> {
    let state = state.clone();
    Box::new(move |request| {
        let state = state.clone();
        Box::pin(async move {
            state
                .media_pool
                .offers(&crate::media_pool::MediaPoolDeps::from(&state), request)
                .await
                .selected_node_id
        })
    })
}

/// One public socket owner spanning clock-only observation and normal HTTP.
/// Routing is selected per request, so already-open keepalive connections
/// cannot retain the pending router after activation.
pub struct StartupObservationHttp {
    #[cfg(feature = "cluster")]
    bind: SocketAddr,
    #[cfg(any(test, feature = "test-support"))]
    prebound: tokio::sync::Mutex<Option<tokio::net::TcpListener>>,
    router: Arc<std::sync::RwLock<axum::Router>>,
    tasks: tokio::sync::Mutex<Option<StartupObservationTasks>>,
    stop: tokio_util::sync::CancellationToken,
}

struct StartupObservationTasks {
    server: tokio::task::JoinHandle<anyhow::Result<HttpDrain>>,
    observer: crate::clock_offset::ClockObserver,
    probe: Option<tokio::task::JoinHandle<()>>,
    probe_stop: tokio_util::sync::CancellationToken,
}

impl StartupObservationHttp {
    pub fn new(_bind: SocketAddr) -> Self {
        Self {
            #[cfg(feature = "cluster")]
            bind: _bind,
            #[cfg(any(test, feature = "test-support"))]
            prebound: tokio::sync::Mutex::new(None),
            router: Arc::new(std::sync::RwLock::new(axum::Router::new())),
            tasks: tokio::sync::Mutex::new(None),
            stop: tokio_util::sync::CancellationToken::new(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_listener(listener: tokio::net::TcpListener) -> std::io::Result<Self> {
        let mut owner = Self::new(listener.local_addr()?);
        owner.prebound = tokio::sync::Mutex::new(Some(listener));
        Ok(owner)
    }

    /// [`Self::from_listener`] for a socket bound outside a runtime, such as
    /// the one [`owned_loopback_config`] returns. Call it inside the runtime
    /// that will serve the socket.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_std_listener(listener: std::net::TcpListener) -> std::io::Result<Self> {
        listener.set_nonblocking(true)?;
        Self::from_listener(tokio::net::TcpListener::from_std(listener)?)
    }

    async fn stop_probe(&self) {
        let mut tasks = self.tasks.lock().await;
        if let Some(tasks) = tasks.as_mut() {
            tasks.probe_stop.cancel();
            if let Some(mut probe) = tasks.probe.take() {
                if tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, &mut probe)
                    .await
                    .is_err()
                {
                    probe.abort();
                    let _ = probe.await;
                }
            }
        }
    }

    /// Whether clock-only observation has started on this socket.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn observing_clock(&self) -> bool {
        self.observer().await.is_some()
    }

    async fn observer(&self) -> Option<crate::clock_offset::ClockObserver> {
        self.tasks
            .lock()
            .await
            .as_ref()
            .map(|tasks| tasks.observer.clone())
    }

    pub async fn stop_and_drain(&self) {
        self.stop.cancel();
        self.stop_probe().await;
        if let Some(mut tasks) = self.tasks.lock().await.take() {
            if tokio::time::timeout(
                SHUTDOWN_DRAIN_TIMEOUT + Duration::from_secs(1),
                &mut tasks.server,
            )
            .await
            .is_err()
            {
                tasks.server.abort();
                let _ = tasks.server.await;
            }
        }
    }

    async fn serve_normal(
        &self,
        app: axum::Router,
        shutdown: impl std::future::Future<Output = ()> + Send,
    ) -> anyhow::Result<HttpDrain> {
        self.activate(app)?;
        self.serve_activated(shutdown).await
    }

    /// Route every later request to the application. The socket already
    /// accepts connections, so once this returns none is told the server is
    /// starting, whether or not [`Self::serve_activated`] has been polled.
    fn activate(&self, app: axum::Router) -> anyhow::Result<()> {
        *self
            .router
            .write()
            .map_err(|_| anyhow::anyhow!("startup router ownership poisoned"))? = app;
        Ok(())
    }

    /// Own the activated socket until `shutdown`, then drain it.
    async fn serve_activated(
        &self,
        shutdown: impl std::future::Future<Output = ()> + Send,
    ) -> anyhow::Result<HttpDrain> {
        let mut tasks = self
            .tasks
            .lock()
            .await
            .take()
            .ok_or_else(|| anyhow::anyhow!("startup observation socket was not installed"))?;
        tokio::pin!(shutdown);
        let result = tokio::select! {
            result = &mut tasks.server => result.context("startup HTTP task").and_then(|result| result),
            () = &mut shutdown => {
                self.stop.cancel();
                (&mut tasks.server).await.context("startup HTTP task").and_then(|result| result)
            }
        };
        self.stop.cancel();
        tasks.probe_stop.cancel();
        if let Some(mut probe) = tasks.probe.take() {
            if tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, &mut probe)
                .await
                .is_err()
            {
                probe.abort();
                let _ = probe.await;
            }
        }
        result
    }
}

/// Seconds a client is told to wait before asking a still-starting server again.
#[cfg(feature = "cluster")]
const STARTUP_PENDING_RETRY_SECS: u64 = 2;

/// The page a browser gets while the server is still starting: it says so and
/// reloads itself, so a tab opened during startup lands in the app on its own.
#[cfg(feature = "cluster")]
const STARTUP_PENDING_HTML: &str = concat!(
    "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">",
    "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">",
    "<meta http-equiv=\"refresh\" content=\"3\"><title>Starting…</title>",
    "<style>body{margin:0;min-height:100vh;display:grid;place-items:center;",
    "background:#111;color:#ddd;font:16px/1.5 system-ui,sans-serif}",
    "main{max-width:32em;padding:24px;text-align:center}h1{font-size:22px;margin:0 0 8px}",
    "p{margin:0;color:#aaa}</style></head><body><main role=\"status\">",
    "<h1>The server is starting</h1>",
    "<p>This page reloads by itself when it is ready.</p></main></body></html>",
);

/// Every route but the clock observation while the store is still coming up.
///
/// The listener is bound before the store is selected so a joining learner can
/// answer clock observation, which leaves a window — seconds on a standalone
/// server, as long as a snapshot transfer on a cluster node — in which the
/// socket accepts connections the application cannot serve yet. Axum's default
/// fallback answered those with an empty 404: a browser saw a blank page,
/// `/readyz` said "not found" rather than "not ready", and a client probing
/// `/api/v1/server` was told there was no plurx server here. A 503 with
/// Retry-After is the truthful answer, and it carries the typed code every
/// client already dispatches on.
#[cfg(feature = "cluster")]
async fn startup_pending(headers: axum::http::HeaderMap) -> axum::response::Response {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    let browser = headers
        .get(header::ACCEPT)
        .and_then(|accept| accept.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"));
    let response = if browser {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            STARTUP_PENDING_HTML,
        )
            .into_response()
    } else {
        http::error::ApiError::TypedRetry {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "server_starting",
            message: "the server is starting; retry shortly".into(),
            retry_after_seconds: STARTUP_PENDING_RETRY_SECS,
        }
        .into_response()
    };
    startup_pending_headers(response)
}

/// `/readyz` keeps its own contract while pending: plain text, 503, and a
/// one-word reason (API.md §22.1), so status tables that print the body show
/// `starting` rather than a JSON object.
#[cfg(feature = "cluster")]
async fn startup_pending_readyz() -> axum::response::Response {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    startup_pending_headers(
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "starting\n",
        )
            .into_response(),
    )
}

#[cfg(feature = "cluster")]
fn startup_pending_headers(mut response: axum::response::Response) -> axum::response::Response {
    use axum::http::{header, HeaderValue};
    let headers = response.headers_mut();
    headers.insert(
        header::RETRY_AFTER,
        HeaderValue::from(STARTUP_PENDING_RETRY_SECS),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

impl Drop for StartupObservationHttp {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[cfg(feature = "cluster")]
impl cluster::StartupClock for StartupObservationHttp {
    fn start(
        &self,
        clock: cluster::ClockOperations,
        node_id: String,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<(), plurx_core::error::StoreError>> + Send + '_,
        >,
    > {
        Box::pin(async move {
            let mut tasks = self.tasks.lock().await;
            if tasks.is_some() {
                return Err(plurx_core::error::StoreError::Database(
                    "clock observation socket already owned".into(),
                ));
            }
            #[cfg(any(test, feature = "test-support"))]
            let prebound = self.prebound.lock().await.take();
            #[cfg(not(any(test, feature = "test-support")))]
            let prebound: Option<tokio::net::TcpListener> = None;
            let listener = match prebound {
                Some(listener) => listener,
                None => bind_listener(self.bind)
                    .await
                    .map_err(|error| plurx_core::error::StoreError::Database(error.to_string()))?,
            };
            let observer = crate::clock_offset::ClockObserver::new(clock.clone());
            let pending = axum::Router::new()
                .route(
                    http::internal_clock::PATH,
                    axum::routing::get(http::internal_clock::observation_snapshot),
                )
                .route("/readyz", axum::routing::get(startup_pending_readyz))
                .with_state(http::internal_clock::ObservationContext {
                    clock,
                    node_id,
                    observer: observer.clone(),
                })
                .fallback(startup_pending)
                .layer(axum::middleware::from_fn(
                    crate::cluster::calls::auth_refusal_response,
                ));
            *self.router.write().map_err(|_| {
                plurx_core::error::StoreError::Database("startup router ownership poisoned".into())
            })? = pending;
            let router = Arc::clone(&self.router);
            let dispatch = axum::Router::new().fallback(axum::routing::any(
                move |request: axum::http::Request<axum::body::Body>| {
                    let router = Arc::clone(&router);
                    async move {
                        let app = router
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone();
                        match tower::ServiceExt::oneshot(app, request).await {
                            Ok(response) => response,
                            Err(never) => match never {},
                        }
                    }
                },
            ));
            let stop = self.stop.clone();
            let server = tokio::spawn(serve_http_listener(
                "startup_observation",
                listener,
                dispatch,
                async move { stop.cancelled().await },
                HTTP_TIMEOUTS,
            ));
            let probe_stop = self.stop.child_token();
            let probe_owner = observer.clone();
            let probe_shutdown = probe_stop.clone();
            let probe = tokio::spawn(async move { probe_owner.run(probe_shutdown).await });
            *tasks = Some(StartupObservationTasks {
                server,
                observer,
                probe: Some(probe),
                probe_stop,
            });
            Ok(())
        })
    }
}

/// How a Bonjour record gets published. A parameter rather than a direct call
/// because registering one puts a service on the local network, which a test
/// must not do to check that discovery is best-effort.
pub type MdnsAdvertiser =
    fn(&str, &str, &str, Option<&str>, SocketAddr, &str) -> anyhow::Result<mdns_sd::ServiceDaemon>;

/// Bind the HTTP listener, naming the address when it cannot be had — the
/// common boot failure is a port already in use, and "Address already in use"
/// alone does not say which one.
async fn bind_listener(bind: SocketAddr) -> anyhow::Result<tokio::net::TcpListener> {
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("binding {bind}"))?;
    // The listener contract (cluster_activation, operators) names the daemon target.
    tracing::info!(target: "plurxd", addr = %listener.local_addr()?, "listening");
    Ok(listener)
}

/// Start LAN discovery for a server other devices can actually reach.
///
/// A loopback-only bind is common in proxy deployments, and publishing it would
/// produce a tempting setup button in every client on the network that can
/// never connect — so nothing is advertised at all in that case. Both
/// protocols are best-effort past that point: failing to join multicast must
/// not take down the HTTP server.
fn start_discovery<S: discovery::StandingSource>(
    config: &Config,
    identity: discovery::Identity,
    present_nodes: bool,
    advertiser: MdnsAdvertiser,
    standing: S,
) -> Option<discovery::Owner> {
    let lan = !config.server.bind.ip().is_loopback();
    let gdm = gdm_responder_port(lan, config.server.bind).map(|port| discovery::Gdm {
        identity: identity.clone(),
        advertised: discovery::Advertised {
            name: config.server.name.clone(),
            present_nodes,
        },
        http_port: config.server.bind.port(),
        port,
    });
    if gdm.is_none() && (!lan || !mdns_advertising_enabled()) {
        return None;
    }
    let config = config.clone();
    // Bonjour publishes one record per node, whatever Plex clients are shown.
    let discovery::Identity {
        instance_id,
        node_id,
        ..
    } = identity;
    let node_id = (!config.cluster.advertise_host.trim().is_empty()).then_some(node_id);
    Some(discovery::Owner::start(
        standing,
        move || start_bonjour(&config, &instance_id, node_id.as_deref(), advertiser, lan),
        gdm,
    ))
}

/// The native plurx discovery contract, which the Apple clients browse for.
///
/// Best-effort: a node that cannot register still serves HTTP, and clients
/// reach it by address instead. Compose deployments turn the in-process
/// advertiser off and run `plurxd advertise` in a host-network companion,
/// because multicast cannot cross a bridge.
fn start_bonjour(
    config: &Config,
    instance_id: &str,
    node_id: Option<&str>,
    advertiser: MdnsAdvertiser,
    lan_discovery: bool,
) -> Option<mdns_sd::ServiceDaemon> {
    if !lan_discovery {
        return None;
    }
    if !mdns_advertising_enabled() {
        tracing::info!("in-process Bonjour advertising disabled");
        return None;
    }
    let name = discovery_name(
        &config.server.name,
        system_hostname().as_deref(),
        primary_lan_address().as_ref(),
    );
    let instance_name = instance_label(&name, node_id);
    match advertiser(
        instance_id,
        &name.label,
        &instance_name,
        node_id,
        config.server.bind,
        crate::version::SEMVER,
    ) {
        Ok(daemon) => Some(daemon),
        Err(error) => {
            tracing::warn!(%error, "Bonjour discovery advertiser unavailable");
            None
        }
    }
}

/// Start the daemon's background loops.
///
/// Three of these are cluster-wide work and take a live eligibility check on
/// every pass, so a node carrying no vote runs none of them and a promoted one
/// starts without a restart: the scheduler (which dispatches every leased
/// singleton job), the Trakt two-way sync, and the watched outbox. All three
/// mutate replicated state on behalf of the whole server.
///
/// Everything else here is node-local by construction and must keep running on
/// a learner. The store-metrics and replication loops describe *this* process —
/// a learner's lag is precisely what an operator needs to see. The membership
/// heartbeat is how a node stays in the roster and keeps its protocol
/// capability proof current; a learner that stopped heartbeating would read as
/// unreachable. The offline source probe answers questions about this node's
/// own files and has to run everywhere for any node's removal to be provable.
/// The serving-fence, media-pool, shared-cache, transcode, artwork-
/// materialization and storage-probe loops act on bytes and hardware this
/// process owns.
///
/// Two of them are not node-local, and saying they were was wrong.
/// `maintain_media_sessions` ends *any* node's expired sessions and prunes
/// `job_leases`; `expire_offline_packages` expires the whole cluster's. Both
/// are idempotent sweeps over rows that have already passed a deadline, both
/// reach the same answer whoever runs them, and every voter already runs them
/// concurrently today — so a learner running them too changes nothing. They
/// stay ungated because a cluster where only voters swept would leave expired
/// sessions and packages alive whenever the sweeping voter was down, and
/// because gating them would buy nothing: a sweep is not a singleton.
///
/// The offline-package loop is the exception inside the exception, and it is
/// gated: its expiry sweep is one of the two above, but claiming the next
/// queued package is not a sweep at all — it pops from a cluster-wide queue
/// and binds the work to this node. See `offline::prepare_loop`.
fn spawn_background_loops(
    state: &AppState,
    background_shutdown: tokio_util::sync::CancellationToken,
) {
    tokio::spawn(plurx_core::process::observation::sample_loop(
        background_shutdown.clone(),
    ));
    tokio::spawn(http::remote::invitations::worker::run(
        state.clone(),
        background_shutdown.clone(),
    ));
    tokio::spawn(Arc::clone(&state.sharing).run(state.clone(), background_shutdown.clone()));
    tokio::spawn(Arc::clone(&state.sharing).claim_loop(state.clone(), background_shutdown.clone()));
    // Crash recovery for orphaned shared-playback receiver routes; ends on drain.
    tokio::spawn(
        crate::http::shared_receiver_playback::receiver_recovery_loop(
            state.clone(),
            background_shutdown.clone(),
        ),
    );
    // Plex playback: stop and settle sessions a lapsed owner left behind.
    tokio::spawn(crate::plex_source::sweep::run(
        state.clone(),
        background_shutdown.clone(),
    ));
    // Source counterpart: settle incarnations an earlier boot of this node
    // owned, so their bindings and the grant's occupancy release.
    tokio::spawn(
        crate::http::shared_source_playback::superseded_reconcile_loop(
            state.clone(),
            background_shutdown.clone(),
        ),
    );
    tokio::spawn(crate::clock_offset::run(
        state.clone(),
        background_shutdown.clone(),
    ));
    tokio::spawn(crate::cluster_feature_facts::background_loop(
        state.clone(),
        background_shutdown.clone(),
    ));
    tokio::spawn(http::file_grants::prune_loop(
        state.clone(),
        background_shutdown.clone(),
    ));
    tokio::spawn(http::playback_handoffs::prune_loop(
        state.clone(),
        background_shutdown.clone(),
    ));
    tokio::spawn(subtitle_translation_app::worker::run(
        state.clone(),
        background_shutdown.clone(),
    ));
    tokio::spawn(subtitle_translation_app::schedule::run(
        state.clone(),
        background_shutdown.clone(),
    ));
    tokio::spawn(subtitle_downloads::automatic_loop(
        state.clone(),
        background_shutdown.clone(),
    ));
    tokio::spawn(state.clone().store_metrics_loop());
    tokio::spawn(http::plex_census::flush_loop(
        Arc::clone(&state.plex_census),
        background_shutdown.clone(),
    ));
    tokio::spawn(Arc::clone(&state.backup).schedule_loop(background_shutdown.clone()));
    tokio::spawn(
        crate::http::cluster_operations::membership_status_cache_loop(
            state.clone(),
            background_shutdown.clone(),
        ),
    );
    tokio::spawn(
        crate::http::internal_auth_revocation::cache_admin_revocation_activation_loop(
            state.clone(),
            background_shutdown.clone(),
        ),
    );
    tokio::spawn(crate::http::cluster_operations::peer_status_cache_loop(
        state.clone(),
        background_shutdown.clone(),
    ));
    tokio::spawn(crate::http::cluster_operations::worker_status_cache_loop(
        state.clone(),
        background_shutdown.clone(),
    ));
    state
        .cluster
        .spawn_fence_and_metrics(background_shutdown.clone());
    tokio::spawn(
        std::sync::Arc::clone(&state.transcode)
            .serving_fence_loop(state.cluster.subscribe_authority()),
    );
    let maintenance_passed = tokio::sync::watch::Sender::new(());
    #[cfg(target_os = "linux")]
    tokio::spawn(close_previous_adaptive_attempts(
        state.clone(),
        maintenance_passed.subscribe(),
        background_shutdown.clone(),
    ));
    state.cluster.start_heartbeat_with_relay();
    state.cluster.spawn_replica_checks();
    tokio::spawn(std::sync::Arc::clone(&state.media_pool).poll_loop());
    tokio::spawn(
        std::sync::Arc::clone(&state.media_pool)
            .root_readability_loop(std::sync::Arc::clone(&state.store)),
    );
    tokio::spawn(std::sync::Arc::clone(&state.shared_cache).run(background_shutdown.clone()));
    tokio::spawn(std::sync::Arc::clone(&state.playback_cache).run(background_shutdown.clone()));
    // Fragment indexes are node-local for both storage backends. Validate one
    // bounded page here on every node; cluster leadership is neither required
    // nor sufficient to cover another node's sidecar.
    tokio::spawn(
        std::sync::Arc::clone(&state.jobs)
            .fragment_index_validation_loop(background_shutdown.clone()),
    );
    // Once per process, off the startup path: the fragment-index pass keeps
    // PGS tracks only after this proves the configured ffmpeg behaves as the
    // design measured. Bounded by its own budget and by shutdown; every child
    // it runs is killed on drop and reaped before it returns.
    tokio::spawn(crate::subtitle_ride_along::startup_self_test(
        state.runtime_cache_dir.clone(),
        background_shutdown.clone(),
    ));
    let media_session_deps = media_session_deps(state);
    tokio::spawn(crate::media_sessions::lease_loop(
        media_session_deps.clone(),
        state.cluster.clone(),
    ));
    tokio::spawn(crate::media_sessions::takeover_loop(
        media_session_deps,
        state.cluster.clone(),
        state.settings_changes.clone(),
        media_session_takeover_placement(state),
        // Not the background token: that one ends after the drain.
        state.shutdown.clone(),
    ));
    tokio::spawn(crate::media_sessions::maintenance_loop(
        Arc::clone(&state.store),
        maintenance_passed,
    ));
    tokio::spawn(crate::artifact_integrity::run(
        state.clone(),
        background_shutdown.clone(),
    ));
    tokio::spawn(crate::source_probe::run(
        state.probe_deps(),
        background_shutdown.clone(),
    ));
    tokio::spawn(crate::scrub_previews::sweep::run(
        crate::http::scrub_previews::sweep_deps(state),
        background_shutdown.clone(),
    ));
    tokio::spawn(crate::library_search::semantic::worker(
        crate::library_search::semantic::WorkerDeps {
            store: Arc::clone(&state.store),
            authority: state.jobs.execution_authority(),
            transcode: Arc::clone(&state.transcode),
            node_id: state.node_id.clone(),
            data_dir: PathBuf::from(&state.system.data_dir),
        },
        background_shutdown.clone(),
    ));
    tokio::spawn(crate::library_search::worker(
        crate::library_search::ClassificationDeps {
            store: Arc::clone(&state.store),
            jobs: Arc::clone(&state.jobs),
        },
        background_shutdown.clone(),
    ));
    tokio::spawn(crate::http::channel_subjects::worker(
        state.clone(),
        background_shutdown.clone(),
    ));
    tokio::spawn(crate::http::library_channels::reconcile_loop(
        state.clone(),
        background_shutdown.clone(),
    ));
    // Answers "can you read this package's source?" while a peer is being
    // removed. Every node has to be listening for its own removal to be
    // possible, so this runs whether or not a removal is in progress.
    state.cluster.spawn_source_probe_answers();
    // Artwork filenames are replicated facts, but their bytes are node-local.
    // Reconcile them independently of traffic so every voter is ready to
    // become the public leader before a failover actually happens.
    tokio::spawn(crate::http::images::materialize_loop(state.clone()));
    tokio::spawn(std::sync::Arc::clone(&state.transcode).rate_control_refresh_loop());
    // Compatibility probing stays off startup and session creation. A restart
    // owns one generation; an explicit admin reprobe uses this same owner.
    tokio::spawn({
        let manager = Arc::clone(&state.transcode);
        let cancelled = background_shutdown.clone();
        async move {
            manager.reprobe_video_processing(&cancelled).await;
        }
    });
    tokio::spawn(std::sync::Arc::clone(&state.transcode).scratch_space_loop());
    tokio::spawn(
        std::sync::Arc::clone(&state.live_tv).scratch_sweep_loop(background_shutdown.clone()),
    );
    tokio::spawn(
        std::sync::Arc::clone(&state.live_tv).settings_observer_loop(background_shutdown.clone()),
    );
    tokio::spawn(std::sync::Arc::clone(&state.live_tv).guide_refresh_loop(
        state.cluster.subscribe_authority(),
        background_shutdown.clone(),
    ));
    // Running Live TV survives a loss of serving authority inside the session
    // grace, as rolling and progressive playback do; this loop decides when a
    // loss has outlasted it.
    tokio::spawn(
        state
            .live_tv
            .authority()
            .serving_fence_loop(state.cluster.subscribe_authority()),
    );
    // One queue, one worker: the recording and reminder loops enqueue and
    // never await the network, so an unreachable endpoint cannot delay a
    // capture starting or stopping.
    let (dvr_events, dvr_event_queue) = crate::live_tv::webhook::channel();
    tokio::spawn(crate::live_tv::webhook::webhook_worker(
        std::sync::Arc::clone(&state.live_tv),
        dvr_event_queue,
        background_shutdown.clone(),
    ));
    tokio::spawn(
        std::sync::Arc::clone(&state.live_tv)
            .dvr_loop(dvr_events.clone(), background_shutdown.clone()),
    );
    tokio::spawn(crate::live_tv::dvr::reminder_loop(
        std::sync::Arc::clone(&state.live_tv),
        dvr_events,
        background_shutdown.clone(),
    ));
    tokio::spawn(crate::http::live_tv::guide_replica_loop(
        state.clone(),
        background_shutdown.clone(),
    ));
    let dvr_scan_jobs = std::sync::Arc::clone(&state.jobs);
    tokio::spawn(crate::live_tv::dvr::dvr_library_loop(
        std::sync::Arc::clone(&state.store),
        state.applied.clone(),
        move |library_id, path, interval| {
            let jobs = std::sync::Arc::clone(&dvr_scan_jobs);
            async move { jobs.offer_recording(library_id, path, interval).await }
        },
        background_shutdown.clone(),
    ));
    tokio::spawn(crate::live_tv::dvr::dvr_progress_loop(
        std::sync::Arc::clone(&state.live_tv),
        background_shutdown.clone(),
    ));
    // Reap idle transcode sessions in the background.
    tokio::spawn(std::sync::Arc::clone(&state.transcode).reap_loop(
        #[cfg(target_os = "linux")]
        state.source_start_compactor(),
    ));
    tokio::spawn(std::sync::Arc::clone(&state.transcode).vod_maintain_loop());
    // Post-start complete-output queue publication; VOD create only hands off.
    tokio::spawn(std::sync::Arc::clone(&state.transcode).output_enqueue_loop(background_shutdown));
    // The expiry sweep in here is a cluster-wide idempotent sweep and stays
    // ungated; claiming the next queued package is not, and takes the same
    // live membership check the other cluster-wide loops do.
    tokio::spawn(
        std::sync::Arc::clone(&state.offline)
            .run(std::sync::Arc::new(state.cluster.jobs().clone())),
    );

    // Library storage is not measured at start. The measurement reads media
    // from every root outside source arbitration, so a daemon that took it
    // unasked competed with whatever a viewer started in the same seconds.
    // An admin asks for it from System settings (`remeasure_storage`).

    // Scheduled jobs: library scans, metadata refreshes, probe retries, and
    // transcode-cache cleanup. Every interval defaults to off, so this loop
    // does nothing until someone sets one in Settings.
    tokio::spawn(
        std::sync::Arc::clone(&state.jobs).schedule_loop(std::sync::Arc::clone(&state.transcode)),
    );

    tokio::spawn(
        std::sync::Arc::clone(&state.jobs)
            .background_work_loop(std::sync::Arc::clone(&state.transcode)),
    );

    tokio::spawn(crate::http::images::durable_artwork_loop(state.clone()));
    tokio::spawn(crate::http::transcode_copies::run(state.clone()));

    // Trakt: hourly (and on-demand) two-way sync + the scrobble-pause sweep.
    tokio::spawn(
        std::sync::Arc::clone(&state.trakt)
            .sync_loop(std::sync::Arc::new(state.cluster.jobs().clone())),
    );
    tokio::spawn(std::sync::Arc::clone(&state.trakt).sweep_loop());
    // The watched outbox. Its own loop because a retry scheduled two minutes
    // out has no request to wake it, and a Curator that is down must not stall
    // anything a viewer is waiting on.
    match plurx_core::cluster::coordination::StoreCoordinator::new(
        std::sync::Arc::clone(&state.store),
        state.node_id.clone(),
    ) {
        Ok(coordinator) => {
            tokio::spawn(std::sync::Arc::clone(&state.watched).run(
                crate::watched::DrainAuthority {
                    coordinator,
                    authority: std::sync::Arc::new(state.cluster.jobs().clone()),
                    policy: crate::watched::WatchedLeasePolicy::PRODUCTION,
                },
            ));
        }
        Err(error) => {
            tracing::error!(%error, "the watched outbox drain cannot start without a lease owner id");
        }
    }
}

/// Which port the GDM responder should answer on, or `None` when it must not
/// run at all. A loopback bind is never advertised: publishing it would produce
/// a setup button in every client that can never connect.
fn gdm_responder_port(lan_discovery: bool, bind: SocketAddr) -> Option<u16> {
    if !lan_discovery {
        tracing::info!(%bind, "LAN discovery disabled for loopback bind");
        return None;
    }
    match gdm_bind_port(std::env::var("PLURX_GDM_PORT").ok().as_deref()) {
        Ok(port) => Some(port),
        Err(error) => {
            tracing::warn!(%error, "GDM discovery responder disabled");
            None
        }
    }
}

/// Serve until `shutdown` fires, then drain — for a bounded time.
///
/// Taking the shutdown future rather than installing the signal handler itself
/// is what makes the drain testable, and the drain is the part worth testing. A
/// playback response is a stream: a paced remux holds its connection open for a
/// quarter of the film's runtime, and an HLS playlist poll is only ever moments
/// from the next one. Waiting for all of them means never finishing, so `docker
/// stop` spends its ten-second grace period achieving nothing and then SIGKILLs
/// us — which surfaces as exit 137, indistinguishable at a glance from an
/// out-of-memory kill. Bounding the drain turns that into an orderly exit 0
/// with a line in the log saying what was still open.
async fn serve(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    jellyfin: JellyfinStandardListener,
    https: https::Serving,
    progress: Arc<crate::progress::ProgressCoalescer>,
    mdns: Option<discovery::Owner>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<HttpDrain> {
    // The shutdown future stops both listeners at once; the standard port
    // finishes draining before progress is flushed, like the main one.
    let main = serve_http_listener("main", listener, app, shutdown, HTTP_TIMEOUTS).await;
    let tls = https.drain().await;
    let jellyfin = jellyfin.drain().await;
    let cleanup = drain_serving_state(progress, mdns).await;
    main.and_then(|main| tls.map(|tls| main.and(tls).and(jellyfin)))
        .and_then(|drain| cleanup.map(|()| drain))
}

/// The observation socket transfers its router per request, but shares the
/// same TLS/Jellyfin/progress ownership order as ordinary startup.
async fn serve_observed(
    owner: Arc<StartupObservationHttp>,
    app: axum::Router,
    jellyfin: JellyfinStandardListener,
    https: https::Serving,
    progress: Arc<crate::progress::ProgressCoalescer>,
    mdns: Option<discovery::Owner>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<HttpDrain> {
    let main = owner.serve_normal(app, shutdown).await;
    let tls = https.drain().await;
    let jellyfin = jellyfin.drain().await;
    let cleanup = drain_serving_state(progress, mdns).await;
    main.and_then(|main| tls.map(|tls| main.and(tls).and(jellyfin)))
        .and_then(|drain| cleanup.map(|()| drain))
}

/// How `serve_http`'s shutdown drain ended. Only `Complete` proves that no
/// request can still be running in this process; the Plex census marks its
/// last write clean on exactly that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HttpDrain {
    /// Every open connection finished inside the drain window.
    Complete,
    /// The window passed with connections still open; they were abandoned.
    TimedOut,
}

impl HttpDrain {
    /// A process drained only if every listener it served did.
    fn and(self, other: Self) -> Self {
        if self == Self::Complete && other == Self::Complete {
            Self::Complete
        } else {
            Self::TimedOut
        }
    }
}

/// Jellyfin's standard port, served beside the main listener.
///
/// Jellyfin clients given only a host assume this port at the server root, so
/// the facade answers there too: `http::jellyfin_standard_port_app` maps every
/// request under the facade's mount, and nothing else is reachable on it.
/// Opening it is best-effort, like discovery: a host where the port is taken
/// (a real Jellyfin still running, say) keeps serving on its own port, and
/// Settings -> Developer says why bare-host clients cannot connect. It stops
/// accepting at the same moment as the main listener and drains before
/// playback progress is flushed, so a late progress report through it is not
/// lost.
#[derive(Default)]
struct JellyfinStandardListener {
    stop: tokio_util::sync::CancellationToken,
    task: Option<tokio::task::JoinHandle<anyhow::Result<HttpDrain>>>,
}

impl JellyfinStandardListener {
    pub async fn open(
        address: Option<SocketAddr>,
        app: &axum::Router,
        status: &http::JellyfinStandardPortStatus,
    ) -> Self {
        let mut listener = Self::default();
        let Some(address) = address else {
            status.record(http::JellyfinStandardPort::Off);
            return listener;
        };
        match tokio::net::TcpListener::bind(address).await {
            Ok(socket) => {
                let bound = socket.local_addr().unwrap_or(address);
                tracing::info!(addr = %bound, "listening for Jellyfin clients at the server root");
                status.record(http::JellyfinStandardPort::Listening(bound));
                let stop = listener.stop.clone();
                listener.task = Some(tokio::spawn(serve_http_listener(
                    "jellyfin_standard",
                    socket,
                    http::jellyfin_standard_port_app(app.clone()),
                    async move { stop.cancelled().await },
                    HTTP_TIMEOUTS,
                )));
            }
            Err(error) => {
                tracing::warn!(
                    addr = %address,
                    %error,
                    "Jellyfin standard port unavailable; Jellyfin clients need the /jellyfin address on the main port"
                );
                status.record(http::JellyfinStandardPort::Unavailable {
                    address,
                    error: error.to_string(),
                });
            }
        }
        listener
    }

    fn stop_token(&self) -> tokio_util::sync::CancellationToken {
        self.stop.clone()
    }

    /// Stop accepting, if the shutdown future has not already, and wait for
    /// open connections to finish inside `serve_http`'s drain window.
    async fn drain(mut self) -> HttpDrain {
        self.stop.cancel();
        let Some(task) = self.task.take() else {
            return HttpDrain::Complete;
        };
        match task.await {
            Ok(Ok(drain)) => drain,
            Ok(Err(error)) => {
                tracing::warn!(%error, "Jellyfin standard-port listener stopped with an error");
                HttpDrain::TimedOut
            }
            Err(error) => {
                tracing::warn!(%error, "Jellyfin standard-port listener task failed");
                HttpDrain::TimedOut
            }
        }
    }
}

impl Drop for JellyfinStandardListener {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

async fn drain_serving_state(
    progress: Arc<crate::progress::ProgressCoalescer>,
    mdns: Option<discovery::Owner>,
) -> anyhow::Result<()> {
    // The progress flush and the Bonjour withdrawal are independent, so they
    // drain together and the stop takes the longer of the two, not the sum.
    let withdrawn = async {
        if let Some(discovery) = mdns {
            discovery.shutdown().await;
        }
    };
    let ((), flushed) = tokio::join!(
        withdrawn,
        tokio::time::timeout(PROGRESS_DRAIN_TIMEOUT, progress.drain())
    );
    match flushed {
        Ok(Ok(flushed)) if flushed > 0 => {
            tracing::info!(
                flushed,
                "flushed coalesced playback progress during shutdown"
            );
        }
        Ok(Ok(_)) => {}
        Ok(Err(error)) => {
            tracing::warn!(%error, "could not flush coalesced playback progress during shutdown");
        }
        Err(_) => {
            tracing::warn!(
                after = ?PROGRESS_DRAIN_TIMEOUT,
                "timed out flushing coalesced playback progress during shutdown"
            );
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct HttpTimeouts {
    header_read: Duration,
    h2_keepalive_interval: Duration,
    h2_keepalive_timeout: Duration,
    accept_error_backoff: Duration,
    shutdown_drain: Duration,
}

const HTTP_TIMEOUTS: HttpTimeouts = HttpTimeouts {
    header_read: HEADER_READ_TIMEOUT,
    h2_keepalive_interval: H2_KEEPALIVE_INTERVAL,
    h2_keepalive_timeout: H2_KEEPALIVE_TIMEOUT,
    accept_error_backoff: Duration::from_secs(1),
    shutdown_drain: SHUTDOWN_DRAIN_TIMEOUT,
};

trait HttpAcceptor {
    type Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static;

    async fn accept(&self) -> std::io::Result<(Self::Stream, SocketAddr)>;

    /// The TCP connection under an accepted stream, for listeners devices
    /// fetch video from.
    fn link(_stream: &Self::Stream) -> Option<connection_link::ConnectionLink> {
        None
    }
}

impl HttpAcceptor for tokio::net::TcpListener {
    type Stream = tokio::net::TcpStream;

    async fn accept(&self) -> std::io::Result<(Self::Stream, SocketAddr)> {
        let (stream, remote) = tokio::net::TcpListener::accept(self).await?;
        disable_nagle(&stream, remote);
        Ok((stream, remote))
    }

    fn link(stream: &Self::Stream) -> Option<connection_link::ConnectionLink> {
        connection_link::ConnectionLink::open(stream)
    }
}
impl HttpAcceptor for plurx_core::sharing_tls::SharingTlsListener {
    type Stream = plurx_core::sharing_tls::SharingTlsStream;
    async fn accept(&self) -> std::io::Result<(Self::Stream, SocketAddr)> {
        plurx_core::sharing_tls::SharingTlsListener::accept(self).await
    }
}

/// Send every write as soon as it is made: set `TCP_NODELAY` on an accepted
/// HTTP connection.
///
/// With Nagle's algorithm on, the kernel holds back a write smaller than one
/// segment while earlier data on the connection is still unacknowledged. A
/// media body is a run of large writes that usually ends in a short one, and
/// the peer acknowledges lazily (delayed ACK, 40 ms minimum on Linux), so that
/// last short write can wait one delayed-ACK interval before it leaves. How
/// often a body ends that way depends on write timing, which the media read
/// size changes: measured on loopback, the 128 KiB and 256 KiB reads put most
/// HLS segment fetches into a ~50 ms mode that the 4 KiB read only reached in
/// its tail (docs/streaming/MEDIA-BODY-BUFFERS.md §5.1.1, Decision 6).
///
/// The cost is more, smaller packets on HLS bodies. The HLS pump hands the
/// body one `MEDIA_BODY_ACK_GRANULARITY` (4 KiB) piece and waits for it to be
/// taken before splitting the next, so hyper usually finds the body pending
/// and flushes after each piece: an HLS body leaves as a run of roughly 4 KiB
/// writes. With Nagle on, the kernel merged those writes' sub-segment tails;
/// with it off, each write is sent at once. On a 1500-byte-MTU link a 4 KiB
/// write is two full segments and a 1200-byte tail, about 6% more packets
/// (and ACKs) than full segments would need. Direct play and ranges are not
/// affected: they hand hyper whole `MEDIA_BODY_READ_BUFFER` reads. The
/// post-deploy check (§6) watches packet rate; batching the pump's
/// acknowledgements (M2) is what would coalesce these writes.
///
/// Failing to set the option is not a reason to refuse the connection; it is
/// only slower.
fn disable_nagle(stream: &tokio::net::TcpStream, remote: SocketAddr) {
    if let Err(error) = stream.set_nodelay(true) {
        tracing::debug!(%error, %remote, "could not set TCP_NODELAY on an accepted connection");
    }
}

/// [`serve_http_listener`] for tests, which run one anonymous listener each.
#[cfg(test)]
async fn serve_http<A: HttpAcceptor>(
    listener: A,
    app: axum::Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
    timeouts: HttpTimeouts,
) -> anyhow::Result<HttpDrain> {
    serve_http_listener("test", listener, app, shutdown, timeouts).await
}

/// Serve one HTTP listener until `shutdown`, then drain it. `name` says
/// which of the daemon's listeners this is in every line it logs, so a
/// drain on one listener is never read as the daemon shutting down.
async fn serve_http_listener<A: HttpAcceptor>(
    name: &'static str,
    listener: A,
    app: axum::Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
    timeouts: HttpTimeouts,
) -> anyhow::Result<HttpDrain> {
    let (drain_started, drain_signal) = tokio::sync::oneshot::channel();
    let mut builder = ConnectionBuilder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(timeouts.header_read)
        .keep_alive(true);
    builder
        .http2()
        .timer(TokioTimer::new())
        .keep_alive_interval(Some(timeouts.h2_keepalive_interval))
        .keep_alive_timeout(timeouts.h2_keepalive_timeout)
        // axum's server enables CONNECT for HTTP/2 websocket upgrades. Keep
        // that behavior while taking ownership of the connection builder.
        .enable_connect_protocol();

    let connection_shutdown = tokio_util::sync::CancellationToken::new();
    let mut connections = tokio::task::JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            () = &mut shutdown => break,
        };
        let (stream, remote) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                // Accept errors are listener-local, not evidence that the
                // bound socket is permanently unusable. In particular,
                // descriptor and buffer exhaustion are expected to clear.
                // Backing off keeps a persistent condition from turning the
                // loop into a CPU/log spinner while preserving availability.
                tracing::error!(%error, listener = name, "HTTP listener accept failed; retrying");
                tokio::select! {
                    () = &mut shutdown => break,
                    () = tokio::time::sleep(timeouts.accept_error_backoff) => continue,
                }
            }
        };
        // Connect info is load-bearing for the network-priors handlers in
        // `http::network`, which extract the peer address. The lower-level
        // hyper loop has to insert it explicitly because axum's IncomingStream
        // is private to `axum::serve`.
        let connection_cancel = SharingConnectionCancellation::new();
        let request_cancel = connection_cancel.clone();
        let link = A::link(&stream);
        let request_link = link.as_ref().map(connection_link::ConnectionLink::share);
        let service = tower::ServiceBuilder::new()
            .map_request(move |mut request: Request<Incoming>| {
                request.extensions_mut().insert(ConnectInfo(remote));
                request.extensions_mut().insert(request_cancel.clone());
                if let Some(link) = &request_link {
                    request.extensions_mut().insert(link.clone());
                }
                request.map(axum::body::Body::new)
            })
            .service(app.clone());
        let connection = builder
            .serve_connection_with_upgrades(TokioIo::new(stream), TowerToHyperService::new(service))
            .into_owned();
        let shutdown_connection = connection_shutdown.clone();
        // Reap completed accepted drivers on each admission; the JoinSet owns
        // every remaining writer through daemon drain.
        while connections.try_join_next().is_some() {}
        connections.spawn(async move {
            let _cancel_on_close = connection_cancel.0.clone().drop_guard();
            // Declared before the owned connection so unwinding also drops the
            // actual writer before signalling closure to capacity monitors.
            let _closed_after_writer = connection_cancel.writer_closure_guard();
            // Also before the connection, so its last body can still sample
            // the socket, and released before the closure is announced.
            let link = link;
            let mut connection = Box::pin(connection);
            tokio::select! {
                () = async {
                    tokio::select! {
                        () = connection_cancel.drain_requested() => {},
                        () = shutdown_connection.cancelled() => {},
                    }
                } => {
                    connection.as_mut().graceful_shutdown();
                    tokio::select! {
                        () = connection_cancel.0.cancelled() => {},
                        result = &mut connection => {
                            if let Err(error) = result {
                                tracing::debug!(%error, %remote, "HTTP connection drain ended with an error");
                            }
                        }
                    }
                },
                ()=connection_cancel.0.cancelled()=>{},
                result=&mut connection=> {if let Err(error)=result {tracing::debug!(%error,%remote,"HTTP connection closed with an error");}},
            }
            drop(connection);
            if let Some(link) = link {
                link.close();
            }
            connection_cancel.writer_closed();
            connection_cancel.join_monitors().await;
        });
    }

    // Cancel owned pending TLS handshakes before waiting on active bodies.
    // This also releases the listening socket immediately on shutdown.
    drop(listener);
    let _ = drain_started.send(());
    connection_shutdown.cancel();
    let connections_drained = async { while connections.join_next().await.is_some() {} };
    tokio::pin!(connections_drained);
    let drain = tokio::select! {
        () = &mut connections_drained => {
            tracing::info!(listener = name, "shutdown complete");
            HttpDrain::Complete
        }
        // Only starts counting once the signal has actually arrived: if the
        // channel never fires, this branch stays pending and the server runs.
        _ = async {
            let _ = drain_signal.await;
            tokio::time::sleep(timeouts.shutdown_drain).await;
        } => {
            tracing::warn!(
                listener = name,
                after = ?timeouts.shutdown_drain,
                "drain timed out with connections still open; exiting anyway"
            );
            HttpDrain::TimedOut
        }
    };
    Ok(drain)
}

/// How long to wait for open connections to finish after a shutdown signal.
/// Comfortably inside Docker's default ten-second stop grace period, so the
/// process gets to choose its own exit rather than being killed mid-drain.
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Leaves headroom inside Docker's ten-second stop window after HTTP drain.
const PROGRESS_DRAIN_TIMEOUT: Duration = Duration::from_secs(3);
/// A request head on the LAN should arrive in milliseconds. Fifteen seconds
/// permits a bad Wi-Fi hop without letting a silent socket live forever.
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
/// HTTP/2 has no next-request head to time while idle, so ping it explicitly.
const H2_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);
/// A peer that misses one ping gets another interval to answer before close.
const H2_KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(20);

/// Native plurx discovery contract. The Apple clients declare this exact type
/// in `NSBonjourServices`, so changing it is a protocol change, not a rename.
const MDNS_SERVICE_TYPE: &str = "_plurx._tcp.local.";

/// The normal server advertises directly when it runs on a LAN interface.
/// Docker deployments turn this off and run `plurxd advertise` in a tiny
/// host-network companion instead, because multicast cannot cross a bridge.
fn mdns_advertising_enabled() -> bool {
    std::env::var("PLURX_MDNS_ADVERTISE")
        .ok()
        .map(|value| mdns_advertising_value_enabled(&value))
        .unwrap_or(true)
}

fn mdns_advertising_value_enabled(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

/// The name a picker shows for this server, and whether that name already
/// tells this node apart from the other nodes of the same cluster.
///
/// Distinctness is the only reason a cluster node ever falls back to its node
/// id. Three machines serving one logical server all report the same
/// `server.name`, so a picker built from that alone would offer three
/// identical rows and DNS-SD would rename two of them. A label taken from the
/// machine hostname, or one carrying this node's own LAN address, is already
/// unique on the network — and far more use to a person than a UUID prefix.
///
/// Both of those are properties of the *machine*, not of the node, so this
/// assumes the shipped topology of one node per host (`deploy/docker-compose.yml`
/// fixes `container_name`). Two nodes on one host would compute the same label
/// and DNS-SD would rename the second; their host records stay distinct
/// because those are derived from the node id.
struct DiscoveryName {
    label: String,
    distinct: bool,
}

/// A fresh Compose deployment is named `plurx`, which is useful branding but
/// useless when three machines appear in one picker. Use the machine hostname
/// for that default only; an operator's explicit server name remains theirs.
fn discovery_name(
    configured: &str,
    hostname: Option<&str>,
    address: Option<&IpAddr>,
) -> DiscoveryName {
    let configured = configured.trim();
    let machine = hostname.and_then(normalized_hostname);
    let (label, names_the_machine) = if plurx_core::config::is_default_server_name(configured) {
        match machine {
            Some(host) => (host, true),
            None => (plurx_core::config::DEFAULT_SERVER_NAME.to_owned(), false),
        }
    } else {
        (configured.to_owned(), false)
    };
    let Some(address) = address else {
        return DiscoveryName {
            label,
            distinct: names_the_machine,
        };
    };
    let identified = format!("{label} · {address}");
    // A DNS-SD service instance is one DNS label (63 bytes). A long custom
    // name remains more useful than a registration failure merely to add IP.
    if identified.len() <= 63 {
        DiscoveryName {
            label: identified,
            distinct: true,
        }
    } else {
        DiscoveryName {
            label,
            distinct: names_the_machine,
        }
    }
}

/// The DNS-SD instance name this node publishes: its display name, given a
/// node-id suffix only when the display name cannot tell two peers apart.
///
/// The full node id stays in the TXT record and the host record either way, so
/// nothing that resolves a node loses information; this is only what a person
/// reads in a picker.
fn instance_label(name: &DiscoveryName, node_id: Option<&str>) -> String {
    match node_id {
        Some(node_id) if !name.distinct => {
            clustered_instance_name(&name.label, &node_label_suffix(node_id))
        }
        _ => truncated_label(&name.label),
    }
}

/// The bounded, DNS-safe fragment of an identity that names one node's host
/// record — and, when nothing else can distinguish it, its instance too.
fn node_label_suffix(identity: &str) -> String {
    let suffix: String = identity
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(12)
        .collect();
    if suffix.is_empty() {
        "server".to_owned()
    } else {
        suffix
    }
}

fn normalized_hostname(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.');
    let without_local = trimmed.strip_suffix(".local").unwrap_or(trimmed).trim();
    (!without_local.is_empty() && !without_local.eq_ignore_ascii_case("localhost"))
        .then(|| without_local.to_owned())
}

/// Ask the routing table which local IPv4 address carries mDNS. UDP `connect`
/// chooses an interface without sending a packet, so this works while the
/// server is still offline and avoids accidentally showing a Docker bridge IP.
fn primary_lan_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("224.0.0.251:5353").ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback() && !address.is_unspecified()).then_some(address)
}

/// The machine name the picker shows: the same resolution the cluster roster
/// and `/api/v1/server` use, so a picker row and Settings name a node alike.
fn system_hostname() -> Option<String> {
    plurx_core::cluster::membership_types::system_short_hostname()
}

#[derive(Deserialize)]
struct DiscoveryServerInfo {
    name: String,
    version: String,
    instance_id: String,
    node_id: String,
    cluster_advertisement: bool,
}

pub async fn advertise_with(
    server: &str,
    advertiser: MdnsAdvertiser,
    retry_after: Duration,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    discovery::companion(server, advertiser, retry_after, shutdown).await
}

/// The HTTP client the companion asks the server with.
///
/// Bounded, because the companion's whole loop is "ask again in two seconds":
/// a request with no timeout against a half-open connection would hang the
/// retry loop forever and the server would never be advertised. It follows
/// no redirect: the companion asks the server's own HTTP port directly, so a
/// redirect is a misconfiguration to report, not a hop to take.
fn discovery_client() -> anyhow::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("building discovery HTTP client")
}

/// The base URL, the port to advertise, and where the server identity lives.
///
/// The port is taken from the URL rather than assumed, because the whole
/// purpose of this companion is a server published on the *host* at whatever
/// port the operator mapped — advertising the container's port would produce a
/// Bonjour record no client on the LAN can connect to.
fn discovery_endpoints(server: &str) -> anyhow::Result<(reqwest::Url, u16, reqwest::Url)> {
    let base = reqwest::Url::parse(server).context("parsing discovery server URL")?;
    anyhow::ensure!(
        matches!(base.scheme(), "http" | "https"),
        "discovery server URL must use http or https"
    );
    let port = base
        .port_or_known_default()
        .context("discovery server URL has no port")?;
    let info_url = base
        .join("/api/v1/server")
        .context("building discovery server-info URL")?;
    Ok((base, port, info_url))
}

/// Wait for the server to come up and tell us who it is, or for the process to
/// be asked to stop.
///
/// The companion container starts beside the server, not after it, so a refused
/// connection is the normal first few seconds rather than a failure. It retries
/// indefinitely — there is nothing else for it to do — but logs the first
/// attempt and then only every fifteenth, so a server that never appears leaves
/// a trail without filling the log with one line every two seconds.
async fn await_discovery_identity(
    client: &reqwest::Client,
    base: &reqwest::Url,
    info_url: reqwest::Url,
    retry_after: Duration,
    shutdown: &mut (impl std::future::Future<Output = ()> + Unpin),
) -> Option<DiscoveryServerInfo> {
    let mut failed_attempts = 0_u64;
    loop {
        let observed = tokio::select! {
            biased;
            () = &mut *shutdown => return None,
            observed = async {
                if !discovery::eligibility(client, base).await?.advertise {
                    return Ok::<_, anyhow::Error>(None);
                }
                fetch_discovery_server_info(client, info_url.clone()).await.map(Some)
            } => observed,
        };
        match observed {
            Ok(Some(info)) => return Some(info),
            Ok(None) => failed_attempts = 0,
            Err(error) => {
                failed_attempts = failed_attempts.saturating_add(1);
                if should_log_wait(failed_attempts) {
                    tracing::warn!(%error, server = %base, "waiting for server before advertising Bonjour");
                }
            }
        }
        tokio::select! {
            biased;
            () = &mut *shutdown => return None,
            () = tokio::time::sleep(retry_after) => {}
        }
    }
}

/// The first failure, then one line every thirty seconds. A server that never
/// appears has to leave a trail; it must not fill the log while doing so.
fn should_log_wait(failed_attempts: u64) -> bool {
    failed_attempts == 1 || failed_attempts.is_multiple_of(15)
}

async fn fetch_discovery_server_info(
    client: &reqwest::Client,
    url: reqwest::Url,
) -> anyhow::Result<DiscoveryServerInfo> {
    client
        .get(url)
        .send()
        .await
        .context("requesting server identity")?
        .error_for_status()
        .context("server identity request failed")?
        .json()
        .await
        .context("decoding server identity")
}

/// The two `ServiceDaemon` calls a registration makes. Naming them is what lets
/// a test decide a registration — and each way one fails — against a fake,
/// instead of publishing a real Bonjour record on the local network.
trait MdnsRegistrar {
    /// The daemon's event stream. It ends when the daemon is gone.
    fn monitor(&self) -> anyhow::Result<Box<dyn Iterator<Item = mdns_sd::DaemonEvent> + Send>>;

    /// Publish one record.
    fn register(&self, service: mdns_sd::ServiceInfo) -> anyhow::Result<()>;
}

impl MdnsRegistrar for mdns_sd::ServiceDaemon {
    fn monitor(&self) -> anyhow::Result<Box<dyn Iterator<Item = mdns_sd::DaemonEvent> + Send>> {
        let events = mdns_sd::ServiceDaemon::monitor(self).context("monitoring mDNS daemon")?;
        Ok(Box::new(std::iter::from_fn(move || events.recv().ok())))
    }

    fn register(&self, service: mdns_sd::ServiceInfo) -> anyhow::Result<()> {
        mdns_sd::ServiceDaemon::register(self, service).context("registering plurx Bonjour service")
    }
}

/// Drain a daemon's events, logging the ones that report a failure.
///
/// This is where an unusable interface or a socket the kernel refused actually
/// surfaces: `mdns-sd` opens its multicast sockets on the daemon thread, so
/// `register` can return `Ok` for a record that never reaches the network.
fn log_mdns_events(events: impl Iterator<Item = mdns_sd::DaemonEvent>) {
    for event in events {
        if let mdns_sd::DaemonEvent::Error(error) = event {
            tracing::warn!(%error, "Bonjour discovery daemon error");
        }
    }
}

/// Put one record on a daemon and leave its error monitor draining.
///
/// Every decision `start_mdns_advertiser` makes is here: a daemon that cannot
/// be monitored, a record that cannot be built, and a registration the daemon
/// refuses are each an error the caller reports and carries on from. Monitoring
/// is established before the record exists, so a failure the registration
/// provokes cannot be missed.
fn register_advertiser(
    daemon: &impl MdnsRegistrar,
    instance_id: &str,
    name: &str,
    instance_name: &str,
    node_id: Option<&str>,
    bind: SocketAddr,
    version: &str,
) -> anyhow::Result<()> {
    let monitor = daemon.monitor()?;
    std::thread::Builder::new()
        .name("plurx-mdns-monitor".to_owned())
        .spawn(move || log_mdns_events(monitor))
        .context("starting mDNS monitor")?;

    let service = mdns_service_info(instance_id, name, instance_name, node_id, bind, version)?;
    daemon.register(service)?;
    tracing::info!(
        service = MDNS_SERVICE_TYPE,
        server_name = name,
        instance_name,
        port = bind.port(),
        "Bonjour discovery advertiser registered"
    );
    Ok(())
}

/// Start the local DNS-SD advertiser and keep its daemon handle alive for the
/// lifetime of the HTTP server. Address auto-detection is correct for the
/// default wildcard bind; an explicit bind advertises only that address.
pub fn start_mdns_advertiser(
    instance_id: &str,
    name: &str,
    instance_name: &str,
    node_id: Option<&str>,
    bind: SocketAddr,
    version: &str,
) -> anyhow::Result<mdns_sd::ServiceDaemon> {
    let daemon = mdns_sd::ServiceDaemon::new().context("starting mDNS daemon")?;
    register_advertiser(
        &daemon,
        instance_id,
        name,
        instance_name,
        node_id,
        bind,
        version,
    )?;
    Ok(daemon)
}

/// Build one testable DNS-SD record. Cluster hosts derive from `node.id`; the
/// logical name remains visible while the full node id stays in TXT metadata.
fn mdns_service_info(
    instance_id: &str,
    name: &str,
    instance_name: &str,
    node_id: Option<&str>,
    bind: SocketAddr,
    version: &str,
) -> anyhow::Result<mdns_sd::ServiceInfo> {
    let host_suffix = node_label_suffix(node_id.unwrap_or(instance_id));
    let hostname = format!("plurx-{host_suffix}.local.");
    let logical_name = if name.trim().is_empty() {
        plurx_core::config::DEFAULT_SERVER_NAME
    } else {
        name
    };
    // A caller that hands over nothing usable still gets a registrable
    // record: an empty instance label is a DNS-SD failure, not an unnamed
    // server. An over-long one is *not* cut here — the bound belongs to
    // whoever chooses the label, and `instance_label` applies it. Past 255
    // bytes `ServiceInfo::new` refuses outright; between 63 and 255 the
    // record builds and the daemon drops the label when it writes the
    // packet, which surfaces only as a warning from the monitor thread. That
    // is the reason both production callers bound the label before this
    // point, and the reason to leave this one honest rather than papering
    // over a caller that did not.
    let instance_name = if instance_name.trim().is_empty() {
        logical_name
    } else {
        instance_name.trim()
    };
    let mut properties = vec![
        ("id", instance_id),
        ("name", logical_name),
        ("version", version),
        ("api", "/api/v1"),
    ];
    if let Some(node_id) = node_id {
        properties.push(("node_id", node_id));
    }
    let addresses = if bind.ip().is_unspecified() {
        String::new()
    } else {
        bind.ip().to_string()
    };
    let service = mdns_sd::ServiceInfo::new(
        MDNS_SERVICE_TYPE,
        instance_name,
        &hostname,
        addresses.as_str(),
        bind.port(),
        properties.as_slice(),
    )?;
    Ok(if bind.ip().is_unspecified() {
        service.enable_addr_auto()
    } else {
        service
    })
}

fn clustered_instance_name(logical_name: &str, node_suffix: &str) -> String {
    let suffix = format!(" · {node_suffix}");
    let name = truncate_to_bytes(logical_name, DNS_LABEL_BYTES.saturating_sub(suffix.len()));
    if name.is_empty() {
        node_suffix.to_owned()
    } else {
        format!("{name}{suffix}")
    }
}

/// One DNS-SD service instance is a single DNS label: 63 bytes, and a
/// registration that overflows it fails outright.
const DNS_LABEL_BYTES: usize = 63;

/// The instance label as it can actually be published.
fn truncated_label(value: &str) -> String {
    truncate_to_bytes(value.trim(), DNS_LABEL_BYTES)
}

/// Cut to a byte budget on a character boundary — the label is bounded in
/// bytes, and a multi-byte name cut mid-character is not a name at all.
fn truncate_to_bytes(value: &str, budget: usize) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if out.len() + ch.len_utf8() > budget {
            break;
        }
        out.push(ch);
    }
    out
}
/// GDM discovery responder: answers Plex clients' multicast `M-SEARCH` on the
/// LAN (docs/CLIENTS.md §3). Multicast is TTL-scoped to the local network, so
/// this never answers WAN queries (avoids GDM/SSDP reflection abuse).
async fn gdm_responder<S: discovery::StandingSource>(
    gdm: discovery::Gdm,
    standing: S,
) -> anyhow::Result<()> {
    let socket = gdm_socket(gdm.port).await?;
    discovery::gdm_run(&socket, gdm, &standing).await
}

/// Bind the GDM port and join the group Plex clients search on.
///
/// Multicast is TTL-scoped to the local network, so this can only ever be
/// reached from the LAN — which is what keeps a GDM responder from becoming
/// the reflection amplifier that the protocol has historically been abused as.
async fn gdm_socket(gdm_port: u16) -> anyhow::Result<tokio::net::UdpSocket> {
    use std::net::Ipv4Addr;

    // Linux test guests can have only loopback and no default multicast
    // route. Join on the same interface as the test client in that build.
    let interface = if cfg!(all(test, target_os = "linux")) {
        Ipv4Addr::LOCALHOST
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    gdm_socket_on(gdm_port, interface).await
}

/// A host with no multicast route, such as one with only loopback, refuses the
/// join. The port is still held, so searches sent straight to it are answered.
async fn gdm_socket_on(
    gdm_port: u16,
    interface: std::net::Ipv4Addr,
) -> anyhow::Result<tokio::net::UdpSocket> {
    let group = plurx_compat_plex::gdm::GDM_MULTICAST_ADDR.parse()?;
    let socket = tokio::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, gdm_port))
        .await
        .context("binding GDM port")?;
    match socket.join_multicast_v4(group, interface) {
        Ok(()) => tracing::info!(port = gdm_port, "GDM discovery responder listening"),
        Err(error) => tracing::warn!(
            %error,
            port = gdm_port,
            "GDM search group not joined; only searches sent to this host are answered"
        ),
    }
    Ok(socket)
}

fn gdm_bind_port(value: Option<&str>) -> anyhow::Result<u16> {
    let Some(value) = value else {
        return Ok(plurx_compat_plex::gdm::GDM_PORT);
    };
    value
        .parse::<u16>()
        .with_context(|| format!("invalid PLURX_GDM_PORT {value:?}"))
}

/// What a measured node hands to the server it is about to become.
pub struct Boot {
    pub source_activation_at_boot: Option<bool>,
    pub resource_runtime: Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    pub store: Arc<dyn plurx_core::store::Store>,
    pub catalogue: plurx_core::store::CatalogueReader,
    pub applied: plurx_core::store::AppliedView,
    pub cluster_parts: cluster::ClusterParts,
    pub identity: plurx_core::storage::LocalIdentity,
    /// Resolved before the store is handed on, so a node that cannot open its
    /// existing Trakt rows fails here rather than at the first sync.
    pub credential_key: Arc<plurx_core::secrets::CredentialKey>,
    pub backup_source: Option<crate::backup::BackupSource>,
    pub dirs: crate::state::Dirs,
    pub encoder_caps: plurx_core::transcode::EncoderCaps,
    pub system: SystemInfo,
    pub logs: logbuf::LogBuffers,
}

/// Everything from a measured node to a served, drained shutdown.
///
/// Separated from [`run`] at exactly the line where startup stops reaching
/// outside the process: above it are the store and the ffmpeg probes, below it
/// is wiring. Taking the shutdown future and the advertiser rather than
/// installing a signal handler and registering on the LAN is what lets the
/// whole sequence run in a test, on a temporary directory and a loopback port.
#[cfg(test)]
async fn boot(
    config: Config,
    parts: Boot,
    advertiser: MdnsAdvertiser,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    boot_observing(
        config,
        parts,
        advertiser,
        shutdown,
        None,
        #[cfg(windows)]
        || Ok(()),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        None,
    )
    .await
}

/// Close what earlier runs of this node claimed and can no longer own, so the
/// rows neither hold their requests' trial domains nor stop the next planned
/// restart. Resource custody has already settled what those runs left behind;
/// a run whose processes might survive keeps its rows. The Store can answer
/// once this node holds serving authority, so that is what starts the first
/// pass.
///
/// A row that such a run had adopted also waits for its route's End, which
/// lease maintenance on any node may write. This node's own maintenance runs
/// whichever node that was, so while a row is left, each successful run of it
/// starts another pass. After a failed pass, regained authority does too.
/// Preparing a restart closes what it can of the rest.
#[cfg(target_os = "linux")]
pub(crate) async fn close_previous_adaptive_attempts(
    state: AppState,
    mut maintained: tokio::sync::watch::Receiver<()>,
    shutdown: tokio_util::sync::CancellationToken,
) {
    use transcode::adaptive_attempts::{AttemptWorker, OwnerlessRows};
    let Some(runtime) = state.resource_runtime.as_deref() else {
        return;
    };
    let worker = AttemptWorker {
        node_id: &state.node_id,
        runtime,
    };
    let mut serving = state.cluster.subscribe_authority();
    let sweep = async {
        loop {
            if serving.wait_for(|serving| serving.ready).await.is_err() {
                return;
            }
            // Marked before the read, so an End that this pass misses is
            // followed by a signal that it does not.
            maintained.borrow_and_update();
            let failed = match state
                .transcode
                .close_ownerless_rows(worker, OwnerlessRows::PreviousInstances)
                .await
            {
                Ok(sweep) => {
                    if sweep.closed > 0 {
                        tracing::info!(
                            closed = sweep.closed,
                            held = sweep.held,
                            "closed adaptive attempts of earlier runs"
                        );
                    }
                    if sweep.held == 0 {
                        return;
                    }
                    false
                }
                Err(error) => {
                    tracing::warn!(%error, "an earlier run's adaptive attempt stays held");
                    true
                }
            };
            let next = tokio::select! {
                next = maintained.changed() => next,
                next = serving.changed(), if failed => next,
            };
            if next.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = shutdown.cancelled() => {}
        () = sweep => {}
    }
}

/// One startup line naming every capacity dimension this node could not
/// measure and why. Admission refuses work that needs an Unknown dimension,
/// so this is where a refused direct play or encode is first explained.
async fn log_unknown_capacity(state: &AppState) {
    let Some(runtime) = state.resource_runtime.as_ref() else {
        return;
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let observed = match runtime.refresh_admission_capacity(deadline).await {
        Ok(_) => runtime.accounting(),
        Err(refusal) => Err(refusal),
    };
    match observed {
        Ok(snapshot) if snapshot.capacity.unknown_measured().is_empty() => {
            tracing::info!(
                memory = ?snapshot.capacity.memory_bytes,
                cpu = ?snapshot.capacity.cpu_ns_per_second,
                "node capacity is known in every measured dimension"
            );
        }
        Ok(snapshot) => tracing::warn!(
            unknown = %snapshot.capacity.describe_unknown(),
            "node capacity is unknown; work that needs these dimensions is refused"
        ),
        Err(refusal) => tracing::warn!(?refusal, "node capacity could not be observed"),
    }
}

pub async fn boot_observing(
    mut config: Config,
    parts: Boot,
    advertiser: MdnsAdvertiser,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
    observation: Option<Arc<StartupObservationHttp>>,
    #[cfg(windows)] report_listener_ready: fn() -> anyhow::Result<()>,
    #[cfg(any(target_os = "linux", target_os = "macos"))] desktop: Option<
        Arc<desktop_control::DesktopControl>,
    >,
) -> anyhow::Result<()> {
    let observation = match observation {
        Some(owner) if owner.tasks.lock().await.is_some() => Some(owner),
        _ => None,
    };
    let prepared_https = https::Prepared::open(&config).await?;
    let https_redirect_port = https::redirect::port(
        config
            .server
            .https
            .enabled
            .then_some(config.server.https.port),
        std::env::var(plurx_core::config::https::HTTPS_REDIRECT_PORT_ENV),
    )?;
    let Boot {
        source_activation_at_boot,
        resource_runtime,
        store,
        cluster_parts,
        catalogue,
        applied,
        identity,
        credential_key,
        backup_source,
        dirs,
        encoder_caps,
        system,
        logs,
    } = parts;
    // `server.name` predates clustering as a node-local config value. Seed it
    // once so an existing installation keeps its name on upgrade, then use the
    // replicated winner on every voter. A joining node's config can therefore
    // never rename the logical server accidentally.
    config.server.name = store
        .get_or_init_setting(keys::SERVER_NAME, &config.server.name)
        .await
        .context("initializing replicated server name")?;
    // "Sign-ins expire" defaults to on; this is the moment it takes effect on
    // an upgraded server, and no device's idle window starts before it.
    let expiry_since =
        http::users::start_token_expiry_clock(store.as_ref(), http::users::unix_now())
            .await
            .context("starting the sign-in expiry clock")?;
    tracing::debug!(expiry_since, "sign-in expiry clock");
    log_startup(&config, &identity);

    let purpose_master = Arc::clone(&credential_key);
    let instance_id = identity.instance_id;
    let node_id = identity.node_id;
    let mut state = build_state(
        &config,
        node_id.clone(),
        instance_id.clone(),
        credential_key,
        backup_source,
        cluster_parts,
        catalogue,
        applied,
        store,
        dirs,
        encoder_caps,
        system,
        logs,
        resource_runtime,
    );
    state.https = Some(Arc::new(https::Control::new(
        node_id.clone(),
        config.clone(),
        prepared_https
            .as_ref()
            .map(|prepared| prepared.identity.clone()),
    )?));
    state
        .sharing
        .observe_source_activation_at_boot(source_activation_at_boot);
    if let Some(owner) = &observation {
        let observer = owner.observer().await.ok_or_else(|| {
            anyhow::anyhow!("startup observation owner disappeared before activation")
        })?;
        anyhow::ensure!(
            observer.belongs_to(&state.cluster.operations().clock()),
            "foreign startup clock owner"
        );
        state.clock_observer = observer;
    }
    let sharing_boot = state.cluster.sharing_boot();
    sharing_boot.record_custody_boot(Some(state.sharing.accepted_drivers.boot_id()));
    sharing_boot
        .announce_custody_boot()
        .await
        .context("publishing actual accepted-driver custody boot")?;
    sharing_boot
        .qualify_purpose_master(purpose_master)
        .await
        .context("qualifying coordinated sharing purpose master")?;
    match tokio::time::timeout(Duration::from_secs(5), sharing_boot.coordinate_purposes()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(code = error.code(), "sharing purpose factory is pending"),
        Err(_) => tracing::warn!(code = "deadline", "sharing purpose factory is pending"),
    }

    // The stored request is not an ffmpeg contract. Exercise the exact
    // production rate-control arguments against this boot's real drivers and
    // publish only the effective result before any session can start.
    state.transcode.initialize_rate_control().await?;
    log_unknown_capacity(&state).await;
    if let Err(error) = state
        .transcode
        .initialize_ordinary_finalizer(std::time::Instant::now() + Duration::from_secs(30))
        .await
    {
        // The root retains any allocated original actor. New ordinary R is
        // refused; captured static S can still serve without a new encoder.
        tracing::warn!(%error, "ordinary finite finalizer is unavailable");
    }
    #[cfg(target_os = "linux")]
    let mut adaptive_attempt_root =
        plurx_core::adaptive_resources::runtime::attempt_root::AttemptRootLifecycle::default();
    #[cfg(target_os = "linux")]
    if let Err(error) = state
        .transcode
        .initialize_adaptive_attempt_root(
            &mut adaptive_attempt_root,
            std::time::Instant::now() + Duration::from_secs(30),
        )
        .await
    {
        tracing::warn!(%error, "adaptive attempt root is unavailable");
    }
    state.live_tv.start_caption_probe();
    // Which artifact identity this node plans into, before anything can plan,
    // and the only time it is decided. It is part of every cache key the node
    // computes, so moving it on a live node would move the key space under
    // work already running; the request is stored when written and read here.
    state.transcode.publish_artifact_qualification().await;
    // Recovery authorization changes no artifact identity, but it still has
    // to be published before the listener accepts the first session.
    state.transcode.publish_automatic_decoder_recovery().await;
    state.transcode.publish_macos_video_processing().await;
    // One bounded telemetry writer owns all node-local event persistence.
    // Register it before the listener can accept the first producer.
    crate::telemetry::initialize(Arc::clone(&state.store))
        .await
        .context("seed playback telemetry settings")?;
    // The Plex façade census continues across restarts (C-07 §8.5). Restored
    // before the listener accepts; an unusable file is a new census, never a
    // refusal to start.
    state
        .plex_census
        .restore_durable(
            &config.storage.data_dir,
            http::plex_census::unix_now_s(),
            http::plex_census::build_source_floor().unwrap_or(0),
        )
        .await;
    let plex_census = Arc::clone(&state.plex_census);
    let background_loops = BackgroundLoopGuard::new();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let native_managed = desktop.is_some();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let native_managed = false;
    sharing_host::claim_route(&state);
    tokio::spawn(sharing_host::run(
        state.clone(),
        background_loops.token(),
        native_managed,
    ));
    tokio::spawn(sharing_network::run(
        state.clone(),
        background_loops.token(),
    ));
    // Independent of every captured manager/sink/transport graph.
    let capture_owners = Arc::clone(&state.live_tv.capture_owners);
    spawn_background_loops(&state, background_loops.token());
    tokio::spawn(http::cluster_operations::replacement::end_finished_restart(
        state.clone(),
        background_loops.token(),
    ));
    #[cfg(unix)]
    http::cluster_operations::replacement::socket::start(
        state.clone(),
        &config.storage.data_dir,
        background_loops.token(),
    );

    let progress = Arc::clone(&state.progress);
    let telemetry_store = Arc::clone(&state.store);
    let ordinary_finalizer_root = Arc::clone(&state.transcode);
    let drain_transcode = Arc::clone(&state.transcode);
    let leave_shutdown = state.shutdown.clone();
    let live_tv_shutdown = Arc::clone(&state.live_tv);
    let operations_shutdown = state.cluster.operations();
    // The database Raft core's own terminal state. A core that quit on a
    // fatal error (a full disk, a storage error, a panic) never serves again
    // in this process, so it resolves the same drain a signal does and the
    // process then exits non-zero for its supervisor to restart.
    let raft_core_failure = state.cluster.core_failure();
    let raft_core_fatal = Arc::new(std::sync::OnceLock::<String>::new());
    let raft_core_fatal_drain = Arc::clone(&raft_core_fatal);
    let discovery_standing = state.cluster.standing_watch();
    let discovery_identity = discovery::Identity {
        instance_id: instance_id.clone(),
        node_id: node_id.clone(),
        deployed: state
            .cluster
            .deployment_enabled(state.cluster_advertisement),
        store: Arc::clone(&state.store),
        cluster: state.cluster.clone(),
    };
    let present_nodes = plurx_core::store::stored_switch(
        state
            .store
            .get_setting(keys::CLUSTER_PRESENT_NODES)
            .await
            .context("reading whether nodes are shown")?
            .as_deref(),
        false,
    );
    let jellyfin_standard_port = Arc::clone(&state.jellyfin_standard_port);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let desktop_server = if let Some(desktop) = &desktop {
        let bind = config.server.bind;
        let ip = match bind.ip() {
            std::net::IpAddr::V4(ip) if ip.is_unspecified() => {
                std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
            }
            std::net::IpAddr::V6(ip) if ip.is_unspecified() => {
                std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
            }
            ip => ip,
        };
        Some(
            desktop
                .serve(
                    state.clone(),
                    format!("http://{}", SocketAddr::new(ip, bind.port())),
                )
                .await?,
        )
    } else {
        None
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let desktop_shutdown = desktop.clone();
    let app = http::router(state);
    tokio::task::spawn_blocking(http::web::warm_static_assets)
        .await
        .context("precompute embedded web assets")?;
    let listener = if observation.is_none() {
        Some(bind_listener(config.server.bind).await?)
    } else {
        None
    };
    let public_listener_stop = tokio_util::sync::CancellationToken::new();
    let https_serving = https::Serving::start(
        prepared_https,
        app.clone(),
        public_listener_stop.clone(),
        leave_shutdown.clone(),
    );
    #[cfg(windows)]
    report_listener_ready()?;
    trigger_shutdown_registration_failpoint("after-listener-bind");
    let mdns = start_discovery(
        &config,
        discovery_identity,
        present_nodes,
        advertiser,
        discovery_standing,
    );
    let jellyfin = JellyfinStandardListener::open(
        config.server.jellyfin_bind(),
        &app,
        &jellyfin_standard_port,
    )
    .await;
    let jellyfin_stop = jellyfin.stop_token();
    // HTTPS and Jellyfin retain the original router. Only the public HTTP
    // listener (including its startup-observation handoff) redirects.
    let app = https::redirect::router(app, https_redirect_port);

    // The select is biased, in order: a signal or a leave that is already
    // pending wins over a core failure, so a deliberate stop is never recorded
    // as a dead core (and never exits non-zero) just because both were ready.
    let shutdown = async move {
        tokio::select! {
            biased;
            () = shutdown => {}
            () = leave_shutdown.cancelled() => {
                tracing::info!("local shutdown requested, draining");
            }
            error = raft_core_failure => {
                tracing::error!(
                    target: "plurx::cluster",
                    %error,
                    "the database Raft core stopped with a fatal error; draining and exiting"
                );
                let _ = raft_core_fatal_drain.set(error);
            }
        }
        // Synchronous, and before anything that waits: the signal that began
        // this drain also reaches FFmpeg, and the producer failures it causes
        // are this node going away, which a takeover exists for, not
        // verdicts that end their routes.
        drain_transcode.begin_process_drain();
        // The drain's first act, while Raft and every listener are still
        // fully up: a stopping leader moves leadership to a caught-up voter
        // (bounded at 10 s), and every replicated node stops campaigning, so
        // the drain's own writes go to the successor and the survivors never
        // wait out a timeout election. It never fails; the drain continues.
        operations_shutdown.hand_off_leadership_for_stop().await;
        // One drain token for both causes: owners that must hand work back
        // before exit (shared session retirement) observe `state.shutdown`,
        // and a signal is as much a drain as a committed leave.
        leave_shutdown.cancel();
        // Stop new media starts before waiting for tuner/FFmpeg ownership to
        // settle. The HTTP server remains alive during this short phase so
        // existing close/resource requests can finish normally.
        operations_shutdown.fence_until_exit().await;
        crate::telemetry::drain_for_shutdown(&telemetry_store).await;
        if let Err(error) = live_tv_shutdown.shutdown().await {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(desktop) = &desktop_shutdown {
                desktop.record_auxiliary_failure();
            }
            tracing::warn!(%error, "Live TV shutdown could not confirm complete cleanup");
        }
        // The main listener stops accepting when this future completes;
        // the Jellyfin standard port stops at the same moment.
        public_listener_stop.cancel();
        jellyfin_stop.cancel();
    };
    let served = if let Some(owner) = observation {
        serve_observed(
            owner,
            app,
            jellyfin,
            https_serving,
            progress,
            mdns,
            shutdown,
        )
        .await
    } else {
        serve(
            listener.expect("normal startup owns its listener"),
            app,
            jellyfin,
            https_serving,
            progress,
            mdns,
            shutdown,
        )
        .await
    };
    let capture_result = capture_owners
        .shutdown(tokio::time::Instant::now() + Duration::from_secs(30))
        .await;
    if let Err(error) = &capture_result {
        tracing::warn!(%error, "capture originals retain native custody");
    }
    // The last census write. It is marked clean only when the HTTP server
    // drained and the original finite collector released its ownership.
    // Once every connection drained, no façade request can still
    // be counted, and the clean mark tells the next start that nothing was
    // lost. A drain that timed out leaves connections that may still finish
    // and be counted after this write, and a serving error says nothing about
    // them, so both write an unclean final record and the next start counts an
    // unclean stop. A failed write is read the same way, which is honest too.
    // Attempt originals still need ordinary collector services and gates. Their
    // external root must drain before ordinary finalizer seals those services.
    // Rolling copy closes need the same services and the open store, so they
    // settle here too, beside the attempts and under the same budget.
    #[cfg(target_os = "linux")]
    let (attempt_root_result, copy_drain_result) = {
        let now = std::time::Instant::now();
        let deadline = now + Duration::from_secs(30);
        // Retiring a live copy first writes to the replicated store, which a
        // dead Raft core refuses for good. A copy that already retired needs
        // only the local journal, so give the drain long enough for those.
        let copy_deadline = if raft_core_fatal.get().is_some() {
            now + Duration::from_secs(5)
        } else {
            deadline
        };
        tokio::join!(
            ordinary_finalizer_root
                .shutdown_adaptive_attempt_root(&mut adaptive_attempt_root, deadline),
            ordinary_finalizer_root.drain_selected_copies_for_shutdown(copy_deadline),
        )
    };
    #[cfg(target_os = "linux")]
    if let Err(error) = &copy_drain_result {
        tracing::warn!(%error, "rolling copy shutdown retains unresolved ownership");
    }
    #[cfg(target_os = "linux")]
    if let Err(error) = &attempt_root_result {
        tracing::warn!(%error, "adaptive attempt shutdown retains original custody");
    }
    #[cfg(target_os = "linux")]
    let ordinary_finalizer_result = if attempt_root_result.is_ok() {
        ordinary_finalizer_root
            .shutdown_ordinary_finalizer(std::time::Instant::now() + Duration::from_secs(30))
            .await
    } else {
        Err(
            "adaptive attempt originals remain held; ordinary cleanup services retain custody"
                .to_owned(),
        )
    };
    #[cfg(not(target_os = "linux"))]
    let ordinary_finalizer_result = ordinary_finalizer_root
        .shutdown_ordinary_finalizer(std::time::Instant::now() + Duration::from_secs(30))
        .await;
    if let Err(error) = &ordinary_finalizer_result {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(desktop) = &desktop {
            desktop.record_auxiliary_failure();
        }
        tracing::warn!(%error, "ordinary finalizer shutdown retains unresolved ownership");
    }
    let clean = matches!(served, Ok(HttpDrain::Complete))
        && ordinary_finalizer_result.is_ok()
        && capture_result.is_ok();
    #[cfg(target_os = "linux")]
    let clean = clean && attempt_root_result.is_ok() && copy_drain_result.is_ok();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        if let Some(server) = desktop_server {
            if let Err(error) = server.finish().await {
                if let Some(desktop) = &desktop {
                    desktop.record_auxiliary_failure();
                }
                tracing::warn!(%error, "native IPC did not drain cleanly");
            }
        }
        if let Some(desktop) = &desktop {
            desktop.record_http_drain(clean);
        }
    }
    if let Err(error) = plex_census
        .flush_durable(http::plex_census::unix_now_s(), clean)
        .await
    {
        tracing::warn!(%error, "could not record the Plex façade census at shutdown");
    }
    exit_after_drain(raft_core_fatal.get(), served.map(drop))
}

/// How a drained daemon ends: as serving ended after a signal or a leave,
/// and with the dead core's verdict, so a non-zero exit status and a bounded
/// store close, after its database Raft core died. The verdict wins over a
/// serving error during that drain, which is logged: the core is the cause.
fn exit_after_drain(
    raft_core_fatal: Option<&String>,
    served: anyhow::Result<()>,
) -> anyhow::Result<()> {
    match raft_core_fatal {
        None => served,
        Some(error) => {
            if let Err(serving) = served {
                tracing::error!(error = %format!("{serving:#}"), "serving also failed while a dead Raft core drained");
            }
            Err(RaftCoreFatal(error.clone()).into())
        }
    }
}

/// The drain's verdict after the database Raft core died. Typed, so the
/// store's close after it is bounded like a committed native close: a dead
/// core's store must not hold the exit, and so the restart, open.
#[derive(Debug)]
struct RaftCoreFatal(String);

impl std::fmt::Display for RaftCoreFatal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "the database Raft core stopped with a fatal error: {}",
            self.0
        )
    }
}

impl std::error::Error for RaftCoreFatal {}

/// Whether the serving result is a dead core's drain.
pub fn drained_a_dead_core(result: &anyhow::Result<()>) -> bool {
    result
        .as_ref()
        .is_err_and(|error| error.downcast_ref::<RaftCoreFatal>().is_some())
}

/// The one line that says what is running and where its data is.
///
/// Both identities are named because they are different things that a cluster
/// makes it possible to confuse: `instance_id` is the logical server clients
/// bind to, `node_id` is the process that owns the local bytes.
fn log_startup(config: &Config, identity: &plurx_core::storage::LocalIdentity) {
    tracing::info!(
        version = crate::version::SEMVER,
        build = crate::version::BUILD,
        server_name = %config.server.name,
        instance_id = %identity.instance_id,
        node_id = %identity.node_id,
        data_dir = %config.storage.data_dir.display(),
        "plurxd starting"
    );
    if crate::version::BUILD == "unknown" {
        // Two fleet nodes shipped "unknown" on 2026-08-17 because a bare
        // `docker compose up -d --build` skips the stamp; "did my deploy
        // land?" then has no answer from inside the product. The image cannot
        // derive the commit itself (`.git` is outside the build context by
        // design), so the deploy path must pass it: `make docker-up`, or
        // PLURX_BUILD_REF="$(git describe --tags --always --dirty)" in the
        // compose environment.
        tracing::warn!(
            "running an UNSTAMPED build — deploys from this image are \
             unattributable; build with `make docker-up` (or set \
             PLURX_BUILD_REF) so the System page can say which commit this is"
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn build_state(
    config: &Config,
    node_id: String,
    cluster_id: String,
    credential_key: Arc<plurx_core::secrets::CredentialKey>,
    backup_source: Option<crate::backup::BackupSource>,
    cluster_parts: cluster::ClusterParts,
    catalogue: plurx_core::store::CatalogueReader,
    applied: plurx_core::store::AppliedView,
    store: Arc<dyn plurx_core::store::Store>,
    dirs: crate::state::Dirs,
    encoder_caps: plurx_core::transcode::EncoderCaps,
    system: SystemInfo,
    logs: logbuf::LogBuffers,
    resource_runtime: Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
) -> AppState {
    let state = AppState::new_configured(
        crate::state::AppConfig {
            sharing_network: config.sharing.clone(),
            server_name: config.server.name.clone(),
            node_id,
            cluster_advertisement: !config.cluster.advertise_host.trim().is_empty(),
            trusted_proxies: config.server.trusted_proxies.clone(),
            scan_prune_percent: config.storage.scan_prune_percent,
            credential_key,
            cluster_parts,
            cluster_id,
            shared_cache_dir: config.cluster.shared_cache_dir.clone(),
            shared_cache_id: config.cluster.shared_cache_id.clone(),
            catalogue,
            applied,
            snapshot_recovery_budgets: crate::state::SnapshotRecoveryBudgets {
                chunk_secs: config.cluster.snapshot_chunk_timeout_secs,
                transfer_secs: config.cluster.snapshot_transfer_timeout_secs,
                install_secs: config.cluster.install_snapshot_timeout_secs,
            },
            data_dir: config.storage.data_dir.clone(),
            credential_key_path: config.cluster.credential_key_path(&config.storage.data_dir),
            backup_source,
        },
        store,
        dirs,
        encoder_caps,
        system,
        logs,
        resource_runtime,
    );
    crate::telemetry::diagnostics(Arc::clone(&state.store))
        .configure_publisher(config.support.clone());
    state
}

/// Every loop that has to keep running whether or not a request arrives.
///
/// A retry scheduled two minutes out has no request to wake it, and a Curator
/// that is down must not stall anything a viewer is waiting on — so each of
/// these owns its own timing rather than riding on traffic.
struct BackgroundLoopGuard {
    shutdown: tokio_util::sync::CancellationToken,
}

impl BackgroundLoopGuard {
    fn new() -> Self {
        Self {
            shutdown: tokio_util::sync::CancellationToken::new(),
        }
    }

    fn token(&self) -> tokio_util::sync::CancellationToken {
        self.shutdown.clone()
    }
}

impl Drop for BackgroundLoopGuard {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// Raise SIGTERM at a named startup boundary in the shipped binary, so two
/// otherwise unobservable windows can be tested rather than argued about.
///
/// `after-listener-bind` hits the sub-millisecond gap between the listener
/// becoming reachable and `serve` first polling the drain: with lazy
/// registration the signal takes its default action and the process dies from
/// signal 15, with eager registration it drains and exits 0.
///
/// `after-store-activation` hits the much wider window before `boot` runs at
/// all: without a watcher observing the installed streams the signal only sits
/// buffered, so the daemon probes hardware and binds a listener anyway and
/// `plurxd starting` appears in its log. With one, startup stops before `boot`.
#[cfg(unix)]
pub fn trigger_shutdown_registration_failpoint(stage: &str) {
    if matches!(
        std::env::var("PLURX_SHUTDOWN_REGISTRATION_FAILPOINT").as_deref(),
        Ok(configured) if configured == stage
    ) {
        // SAFETY: this path is opt-in test instrumentation, and
        // `shutdown_signal` installed the process handler before startup.
        assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
    }
}

#[cfg(not(unix))]
pub fn trigger_shutdown_registration_failpoint(_stage: &str) {}

#[cfg(all(test, target_os = "linux"))]
use crate::dirs::configured_dirs;
#[cfg(test)]
fn create_dirs(data_dir: &std::path::Path) -> anyhow::Result<crate::dirs::Dirs> {
    storage_startup::create_dirs_for_storage_with_protected_policy(
        &plurx_core::config::StorageConfig {
            data_dir: data_dir.to_owned(),
            ..Default::default()
        },
        &[],
        &[],
        storage_startup::StartupScratchCleanup::Clear,
    )
}

#[cfg(test)]
#[path = "../../plurxd/src/storage_startup.rs"]
mod storage_startup;
#[cfg(test)]
use storage_startup::{canonicalize_storage_roots, create_dirs_for_config};

#[cfg(test)]
mod startup_tests;

#[cfg(test)]
#[path = "../../plurxd/src/resource_runtime_startup.rs"]
mod resource_runtime;
#[cfg(test)]
use storage_startup::existing_shared_cache_roots;

#[cfg(all(test, target_os = "linux"))]
pub(crate) use owned_loopback::owned_cluster_config;
#[cfg(test)]
pub(crate) use plurxd_media_core::dv_disk;
