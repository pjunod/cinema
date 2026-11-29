use crate::app_state::AppState;
use crate::network::raft_server;
use crate::network::{api, management};
use crate::{CacheVariants, Client, Error, NodeConfig, init, split_brain_check, store};
use axum::Router;
use axum::routing::{get, post};
use axum::serve::ListenerExt;
use axum_server::accept::NoDelayAcceptor;
use axum_server::tls_rustls::{RustlsAcceptor, RustlsConfig};
use chrono::Utc;
use std::collections::BTreeSet;
use std::fmt::Debug;
use std::net::TcpListener as StdTcpListener;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::task;
use tracing::{debug, info};

#[cfg(feature = "backup")]
use crate::backup;
#[cfg(feature = "dashboard")]
use crate::dashboard;

// PLURX-PATCH: accepted cluster sockets disable Nagle.
//
// A node answers the WebSocket upgrade and then writes its handshake challenge
// as a second small segment. With Nagle on, that segment waits for the ACK of
// the first, and the connecting peer, which has nothing to send until it has
// read the challenge, delays that ACK (40 ms on Linux). OpenRaft opens a new
// stream to every other voter for each linearizable-read leadership check, so
// every consistent read paid the stall. Both listener shapes below are the
// only ones `start_node` serves the Raft and API ports with.
fn nodelay_tls_acceptor(config: RustlsConfig) -> RustlsAcceptor<NoDelayAcceptor> {
    RustlsAcceptor::new(config).acceptor(NoDelayAcceptor::new())
}

fn set_accepted_nodelay(stream: &mut tokio::net::TcpStream) {
    if let Err(error) = stream.set_nodelay(true) {
        debug!("failed to set TCP_NODELAY on an accepted cluster stream: {error}");
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartupPhase {
    Normal,
    ClockObservation,
}

/// Only the staged startup future owns these tasks until Client handoff.
/// Normal startup preserves its existing detached-task behavior. Storage
/// workers are not aborted here: accepted snapshot work must drain first.
struct StartupTaskOwner {
    enabled: bool,
    tasks: Vec<tokio::task::AbortHandle>,
    listeners: crate::startup_cleanup::StartupListenerOwner,
    keepalive: crate::startup_cleanup::Keepalive,
}

impl StartupTaskOwner {
    fn track<T>(&mut self, task: &tokio::task::JoinHandle<T>) {
        if self.enabled {
            self.tasks.push(task.abort_handle());
        }
    }

    fn track_listener(
        &mut self,
        task: tokio::task::JoinHandle<()>,
        handle: axum_server::Handle<std::net::SocketAddr>,
    ) {
        self.listeners.track(task, handle);
    }

    fn handoff(&mut self, client: &Client) {
        self.tasks.clear();
        if self.enabled {
            *client
                .inner
                .startup_listeners
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(std::mem::take(&mut self.listeners));
        }
        self.enabled = false;
    }
}

impl Drop for StartupTaskOwner {
    fn drop(&mut self) {
        if !self.enabled {
            return;
        }
        self.listeners.stop_admitting();
        for task in &self.tasks {
            task.abort();
        }
        let mut listeners = std::mem::take(&mut self.listeners);
        let mut claim = crate::startup_cleanup::CompletionClaim::new(&self.keepalive);
        tokio::spawn(async move {
            if listeners.finish().await.is_ok() {
                claim.confirmed();
            }
        });
    }
}

/// Non-serialized resources whose ownership must survive cancelled startup.
#[derive(Default)]
pub struct StartupResources {
    keepalive: crate::startup_cleanup::Keepalive,
}

impl StartupResources {
    pub fn new(keepalive: Option<Arc<dyn Send + Sync>>) -> Self {
        Self { keepalive }
    }
}

#[allow(clippy::extra_unused_type_parameters)]
pub(crate) async fn start_node_inner<C>(
    node_config: Box<NodeConfig>,
    membership_admission: Option<Arc<dyn crate::membership_admission::MembershipAdmission>>,
    phase: StartupPhase,
) -> Result<Client, Error>
where
    C: Debug + CacheVariants,
{
    start_node_inner_with_resources::<C>(
        node_config,
        membership_admission,
        phase,
        StartupResources::default(),
    )
    .await
}

#[allow(clippy::extra_unused_type_parameters)]
pub(crate) async fn start_node_inner_with_resources<C>(
    mut node_config: Box<NodeConfig>,
    membership_admission: Option<Arc<dyn crate::membership_admission::MembershipAdmission>>,
    phase: StartupPhase,
    resources: StartupResources,
) -> Result<Client, Error>
where
    C: Debug + CacheVariants,
{
    let StartupResources { keepalive } = resources;
    let owned_startup = phase == StartupPhase::ClockObservation || keepalive.is_some();
    let mut startup_storage = crate::startup_cleanup::StartupStorageOwner::new(owned_startup);
    startup_storage.retain(keepalive.clone());
    // Locals drop in reverse declaration order: stop admitting network work
    // synchronously before spawning the asynchronous storage drainage owner.
    let mut startup_tasks = StartupTaskOwner {
        enabled: owned_startup,
        tasks: Vec::new(),
        listeners: Default::default(),
        keepalive: keepalive.clone(),
    };
    if phase == StartupPhase::ClockObservation {
        node_config.learner_only = true;
    }
    node_config.is_valid()?;

    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_err()
    {
        debug!("Error installing default rustls crypto provider, may have been installed already");
    }

    let tls_api_client_config = node_config.tls_api.clone().map(|c| c.client_config());
    let tls_raft = node_config.tls_raft.is_some();
    let tls_raft_no_verify = node_config
        .tls_raft
        .as_ref()
        .map(|c| c.danger_tls_no_verify())
        .unwrap_or(false);
    let tls_api_no_verify = node_config
        .tls_api
        .as_ref()
        .map(|c| c.danger_tls_no_verify())
        .unwrap_or(false);

    let (api_addr, rpc_addr) = {
        let node = node_config
            .nodes
            .iter()
            .find(|node| node.id == node_config.node_id)
            .expect("NodeConfig.node_id not found in NodeConfig.nodes");

        let api_addr = build_listen_addr(
            &node_config.listen_addr_api,
            &node.addr_api,
            tls_api_client_config.is_some(),
        );
        let addr_raft = build_listen_addr(&node_config.listen_addr_raft, &node.addr_raft, tls_raft);

        (api_addr, addr_raft)
    };

    // Check caller-owned sockets before storage startup. The same descriptors
    // remain reserved until the listener tasks take ownership.
    let listeners = match node_config.listeners.take() {
        Some(owned) => Some((
            adopt_listener(owned.raft, &rpc_addr, "Raft")?,
            adopt_listener(owned.api, &api_addr, "API")?,
        )),
        None => None,
    };

    #[cfg(any(feature = "s3", feature = "dashboard"))]
    node_config.init_enc_keys();

    #[cfg(feature = "dashboard")]
    dashboard::init()?;

    #[cfg(all(feature = "backup", feature = "sqlite"))]
    let backup_applied = backup::restore_backup_start(&node_config).await?;

    let raft_config = Arc::new(node_config.raft_config.clone().validate().unwrap());
    let snapshot_transport = crate::LocalSnapshotTransportStatus::new(
        node_config.node_id,
        node_config
            .nodes
            .iter()
            .map(|node| node.id)
            .collect::<BTreeSet<_>>(),
    );

    // One pool for both Raft groups (its key carries the group), shared with
    // `AppState` so the node can report what the pool still holds.
    let idle_raft_connections =
        Arc::new(crate::network::raft_client::IdleConnections::default());

    let _do_reset_metadata = init::check_execute_reset(&node_config.data_dir).await?;
    #[cfg(feature = "sqlite")]
    let raft_db = store::start_raft_db(
        &node_config,
        raft_config.clone(),
        _do_reset_metadata,
        snapshot_transport.clone(),
        Arc::clone(&idle_raft_connections),
        owned_startup,
        keepalive.clone(),
    )
    .await?;

    #[cfg(feature = "sqlite")]
    startup_storage.protect_db(&raft_db);

    #[cfg(feature = "cache")]
    let raft_cache = store::start_raft_cache::<C>(
        &node_config,
        raft_config.clone(),
        snapshot_transport.clone(),
        Arc::clone(&idle_raft_connections),
        owned_startup,
        keepalive.clone(),
    )
    .await?;

    #[cfg(feature = "cache")]
    startup_storage.protect_cache(&raft_cache);

    #[cfg(feature = "sqlite")]
    if let Some(admission) = &membership_admission {
        admission.bind_membership(crate::LocalDbRaftMetrics::from_receiver(
            raft_db.raft.metrics(),
        ))?;
    }

    // Bind both externally advertised sockets before starting either detached
    // server task. A successful `start_node` must mean this exact process owns
    // both listeners; otherwise a late bind failure can be hidden in a spawned
    // task while callers publish the node as ready.
    let (listener_raft, listener_api) = match listeners {
        Some(listeners) => listeners,
        None => (
            bind_listener(&rpc_addr, "Raft")?,
            bind_listener(&api_addr, "API")?,
        ),
    };

    #[cfg(feature = "sqlite")]
    let (tx_client_stream, rx_client_stream) = flume::bounded(1);
    #[cfg(feature = "sqlite")]
    let (tx_client_control, rx_client_control) = flume::bounded(1);

    let state = Arc::new(AppState {
        #[cfg(feature = "sqlite")]
        append_timing_epoch: crate::append_timing::new_source_epoch(),
        app_start: Utc::now(),
        is_shutting_down: AtomicBool::new(false),
        #[cfg(feature = "backup")]
        backups_dir: format!("{}/state_machine/backups", node_config.data_dir),
        id: node_config.node_id,
        #[cfg(feature = "cache")]
        nodes: node_config.nodes.clone(),
        addr_api: api_addr.clone(),
        snapshot_transport,
        idle_raft_connections,
        #[cfg(feature = "sqlite")]
        raft_db,
        #[cfg(feature = "cache")]
        raft_cache,
        raft_lock: Arc::new(Mutex::new(())),
        membership_admission,
        #[cfg(feature = "backup")]
        startup_backup: std::sync::Mutex::new(
            (phase == StartupPhase::ClockObservation).then(|| node_config.backup_config.clone()),
        ),
        secret_api: node_config.secret_api,
        secret_raft: node_config.secret_raft,
        #[cfg(feature = "dashboard")]
        dashboard: dashboard::DashboardState {
            password_dashboard: node_config.password_dashboard,
        },
        #[cfg(any(feature = "backup", feature = "dashboard"))]
        client_request_id: std::sync::atomic::AtomicUsize::new(0),
        #[cfg(any(feature = "backup", feature = "dashboard"))]
        tx_client_stream: tx_client_stream.clone(),
        #[cfg(feature = "dashboard")]
        tx_client_control: tx_client_control.clone(),
        health_check_delay_secs: node_config.health_check_delay_secs,
        learner_only: node_config.learner_only,
        #[cfg(feature = "s3")]
        s3_config: node_config.s3_config.clone(),
    });

    #[cfg(any(feature = "sqlite", feature = "cache"))]
    if phase == StartupPhase::Normal {
        split_brain_check::spawn(
            state.clone(),
            node_config.nodes.clone(),
            node_config.tls_api.is_some(),
            tls_api_no_verify,
        );
    }

    #[cfg(all(feature = "backup", feature = "sqlite"))]
    if backup_applied {
        backup::restore_backup_finish(&state).await;
    }

    let (tx_shutdown, rx_shutdown) = tokio::sync::watch::channel(false);

    let router_internal = Router::new()
        // .route("/stream", get(raft_server_split::stream))
        .route("/stream/sqlite", get(raft_server::stream_sqlite))
        .route("/stream/cache", get(raft_server::stream_cache))
        .route("/health", get(api::health))
        .route("/ping", get(api::ping))
        // .layer(compression_middleware.clone().into_inner())
        .with_state(state.clone());

    info!("rpc internal listening on {}", &rpc_addr);

    let shutdown = shutdown_signal(rx_shutdown.clone());
    if let Some(config) = &node_config.tls_raft {
        let config = config.server_config(&node_config.listen_addr_raft).await;
        let handle = axum_server::Handle::new();
        let server = axum_server::from_tcp(listener_raft)?
            .acceptor(nodelay_tls_acceptor(config))
            .handle(handle.clone());
        let task = task::spawn(Box::pin(async move {
            // TODO find a way to do a graceful shutdown with `axum_server` or to handle TLS
            //  properly with axum directly
            server
                .serve(router_internal.into_make_service())
                .await
                .unwrap();
        }));
        startup_tasks.track_listener(task, handle);
    } else if startup_tasks.enabled {
        let handle = axum_server::Handle::new();
        let server = axum_server::from_tcp(listener_raft)?
            .acceptor(NoDelayAcceptor::new())
            .handle(handle.clone());
        let task = task::spawn(async move {
            server
                .serve(router_internal.into_make_service())
                .await
                .unwrap();
        });
        startup_tasks.track_listener(task, handle);
    } else {
        let listener = TcpListener::from_std(listener_raft)?.tap_io(set_accepted_nodelay);
        let task = task::spawn(Box::pin(async move {
            axum::serve(listener, router_internal.into_make_service())
                .with_graceful_shutdown(shutdown)
                .await
                .unwrap()
        }));
        startup_tasks.track(&task);
    };

    let default_routes = Router::new()
        .nest(
            "/cluster",
            Router::new()
                .route("/add_learner/{raft_type}", post(management::add_learner))
                .route(
                    "/become_member/{raft_type}",
                    post(management::become_member),
                )
                .route(
                    "/membership/{raft_type}",
                    get(management::get_membership)
                        .post(management::post_membership)
                        .delete(management::leave_cluster),
                )
                .route("/metrics/{raft_type}", get(management::metrics))
                .route(
                    "/transport/sqlite",
                    management::snapshot_transport_sqlite_route(
                        &state.secret_api,
                        state.snapshot_transport.clone(),
                    ),
                )
                .route("/elect/{raft_type}", post(management::elect)),
        )
        .route("/listen", get(api::listen))
        .route("/stream/{raft_type}", get(api::stream))
        .route("/backup", post(api::post_create_backup))
        .route("/health", get(api::health))
        .route("/ready", get(api::ready))
        .route("/ping", get(api::ping));

    #[cfg(not(feature = "dashboard"))]
    let router_api = default_routes.with_state(state.clone());
    #[cfg(feature = "dashboard")]
    let router_api = if state.dashboard.password_dashboard.is_some() {
        default_routes
            .route("/", get(dashboard::handlers::redirect_to_index))
            .nest(
                "/dashboard",
                Router::new()
                    .route("/", get(dashboard::handlers::redirect_to_index))
                    .nest(
                        "/api",
                        Router::new()
                            .route("/metrics", get(dashboard::handlers::get_metrics))
                            .route("/pow", get(dashboard::handlers::get_pow))
                            .route("/query", post(dashboard::handlers::post_query))
                            .route(
                                "/session",
                                get(dashboard::handlers::get_session)
                                    .post(dashboard::handlers::post_session),
                            )
                            .route("/tables", get(dashboard::handlers::get_tables))
                            .route(
                                "/tables/{filter}",
                                get(dashboard::handlers::get_tables_filtered),
                            ),
                    )
                    .layer(dashboard::middleware::middleware())
                    .fallback(dashboard::static_files::handler),
            )
            .with_state(state.clone())
    } else {
        default_routes.with_state(state.clone())
    };

    info!("api external listening on {api_addr}");
    if let Some(config) = &node_config.tls_api {
        let config = config.server_config(&node_config.listen_addr_api).await;
        let handle = axum_server::Handle::new();
        let server = axum_server::from_tcp(listener_api)?
            .acceptor(nodelay_tls_acceptor(config))
            .handle(handle.clone());
        let task = task::spawn(Box::pin(async move {
            // TODO find a way to do a graceful shutdown with `axum_server` or to handle TLS
            //  properly with axum directly
            server.serve(router_api.into_make_service()).await.unwrap();
        }));
        startup_tasks.track_listener(task, handle);
    } else if startup_tasks.enabled {
        let handle = axum_server::Handle::new();
        let server = axum_server::from_tcp(listener_api)?
            .acceptor(NoDelayAcceptor::new())
            .handle(handle.clone());
        let task = task::spawn(async move {
            server.serve(router_api.into_make_service()).await.unwrap();
        });
        startup_tasks.track_listener(task, handle);
    } else {
        let listener = TcpListener::from_std(listener_api)?.tap_io(set_accepted_nodelay);
        let task = task::spawn(Box::pin(async move {
            axum::serve(listener, router_api.into_make_service())
                .with_graceful_shutdown(shutdown_signal(rx_shutdown))
                .await
                .unwrap()
        }));
        startup_tasks.track(&task);
    };

    #[cfg(feature = "sqlite")]
    let member_db = {
        let st = state.clone();
        let nodes = node_config.nodes.clone();
        let node_id = node_config.node_id;

        task::spawn(Box::pin(async move {
            init::become_cluster_member(
                st,
                &crate::app_state::RaftType::Sqlite,
                node_id,
                &nodes,
                tls_raft,
                tls_raft_no_verify,
            )
            .await
        }))
    };

    #[cfg(feature = "sqlite")]
    startup_tasks.track(&member_db);

    #[cfg(feature = "cache")]
    let member_cache = {
        let st = state.clone();
        let nodes = node_config.nodes.clone();
        let node_id = node_config.node_id;

        task::spawn(Box::pin(async move {
            init::become_cluster_member(
                st,
                &crate::app_state::RaftType::Cache,
                node_id,
                &nodes,
                tls_raft,
                tls_raft_no_verify,
            )
            .await
        }))
    };

    #[cfg(feature = "cache")]
    startup_tasks.track(&member_cache);

    #[cfg(feature = "sqlite")]
    member_db.await??;
    #[cfg(feature = "cache")]
    member_cache.await??;

    let api_nodes = node_config
        .nodes
        .iter()
        .map(|node| node.addr_api.clone())
        .collect();
    let client = Client::new_local(
        state.clone(),
        api_nodes,
        tls_api_client_config,
        tls_api_no_verify,
        #[cfg(feature = "sqlite")]
        tx_client_stream,
        #[cfg(feature = "sqlite")]
        rx_client_stream,
        #[cfg(feature = "sqlite")]
        tx_client_control,
        #[cfg(feature = "sqlite")]
        rx_client_control,
        tx_shutdown,
        #[cfg(feature = "cache")]
        node_config.rate_limit_cache,
        #[cfg(feature = "sqlite")]
        node_config.rate_limit_db,
    )
    .await;

    #[cfg(any(feature = "sqlite", feature = "cache"))]
    if phase == StartupPhase::ClockObservation {
        split_brain_check::spawn(
            state,
            node_config.nodes.clone(),
            node_config.tls_api.is_some(),
            tls_api_no_verify,
        );
    }
    startup_tasks.handoff(&client);
    startup_storage.handoff();

    // TODO fix that and also start backup cron jobs with no S3 config
    #[cfg(feature = "backup")]
    if phase == StartupPhase::Normal {
        backup::start_cron(
            client.clone(),
            node_config.backup_config,
            #[cfg(feature = "s3")]
            node_config.s3_config,
        );
    }

    Ok(client)
}

fn bind_listener(addr: &str, role: &str) -> Result<StdTcpListener, Error> {
    let listener = StdTcpListener::bind(addr)
        .map_err(|error| Error::Connect(format!("bind {role} listener {addr}: {error}")))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| Error::Connect(format!("configure {role} listener {addr}: {error}")))?;
    Ok(listener)
}

/// Serve on a listener the caller bound, but only if it is bound to the very
/// address this node would otherwise bind; a different socket would serve a
/// port the roster does not advertise.
fn adopt_listener(
    listener: StdTcpListener,
    addr: &str,
    role: &str,
) -> Result<StdTcpListener, Error> {
    let owned = listener
        .local_addr()
        .map_err(|error| Error::Connect(format!("read owned {role} listener address: {error}")))?;
    let expected = std::net::ToSocketAddrs::to_socket_addrs(addr)
        .map_err(|error| Error::Connect(format!("resolve {role} listen address {addr}: {error}")))?
        .any(|address| address == owned);
    if !expected {
        return Err(Error::Config(
            format!(
                "owned {role} listener {owned} is not bound to the {role} listen address {addr}"
            )
            .into(),
        ));
    }
    listener
        .set_nonblocking(true)
        .map_err(|error| Error::Connect(format!("configure {role} listener {addr}: {error}")))?;
    Ok(listener)
}

/// The port will be split off from the `node_addr`
fn build_listen_addr(listen_addr: &str, node_addr: &str, tls: bool) -> String {
    let port = if let Some((_, port)) = node_addr.split_once(':') {
        port
    } else if tls {
        "443"
    } else {
        "80"
    };
    format!("{listen_addr}:{port}")
}

async fn shutdown_signal(mut rx: tokio::sync::watch::Receiver<bool>) {
    let _ = rx.changed().await;
}

#[cfg(test)]
mod nodelay_tests {
    use super::*;
    use axum_server::accept::Accept;
    use tokio::net::{TcpListener, TcpStream};

    async fn accepted_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("listener address");
        let (client, accepted) = tokio::join!(TcpStream::connect(addr), listener.accept());
        (client.expect("connect"), accepted.expect("accept").0)
    }

    #[tokio::test]
    async fn accepted_plain_cluster_streams_disable_nagle() {
        let (_client, mut accepted) = accepted_pair().await;
        assert!(
            !accepted.nodelay().expect("read TCP_NODELAY"),
            "an accepted stream starts with Nagle on, which is what this patch corrects"
        );
        set_accepted_nodelay(&mut accepted);
        assert!(accepted.nodelay().expect("read TCP_NODELAY"));

        let (_client, accepted) = accepted_pair().await;
        let (accepted, ()) = NoDelayAcceptor::new()
            .accept(accepted, ())
            .await
            .expect("plain cluster acceptor");
        assert!(accepted.nodelay().expect("read TCP_NODELAY"));
    }

    #[tokio::test]
    async fn accepted_tls_cluster_streams_disable_nagle() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let config = crate::tls::ServerTlsConfig::server_config_self_signed("127.0.0.1").await;
        let acceptor = nodelay_tls_acceptor(config);
        let (client, accepted) = accepted_pair().await;
        assert!(!accepted.nodelay().expect("read TCP_NODELAY"));

        let client = tokio::spawn(crate::tls::into_tls_stream(
            "127.0.0.1",
            client,
            crate::tls::build_tls_config(true),
        ));
        let (accepted, ()) = acceptor
            .accept(accepted, ())
            .await
            .expect("TLS cluster acceptor");
        client
            .await
            .expect("client task")
            .expect("client handshake");

        assert!(
            accepted.get_ref().0.nodelay().expect("read TCP_NODELAY"),
            "the TLS acceptor the Raft and API listeners use must disable Nagle"
        );
    }
}

#[cfg(test)]
mod owned_listener_tests {
    use super::*;

    #[test]
    fn an_owned_listener_is_served_without_binding_its_address_again() {
        let owned = StdTcpListener::bind("127.0.0.1:0").expect("caller-owned listener");
        let address = owned.local_addr().expect("owned address").to_string();
        let adopted = adopt_listener(owned, &address, "Raft").expect("adopt the owned listener");
        assert_eq!(
            adopted.local_addr().expect("adopted address").to_string(),
            address
        );
        assert_eq!(
            adopted.accept().expect_err("no pending connection").kind(),
            std::io::ErrorKind::WouldBlock,
            "the adopted listener is configured like a bound one"
        );
        assert!(
            bind_listener(&address, "Raft").is_err(),
            "the caller's socket still owns the port; nothing was rebound"
        );
    }

    #[test]
    fn an_owned_listener_on_another_address_is_refused() {
        let owned = StdTcpListener::bind("127.0.0.1:0").expect("caller-owned listener");
        let other = StdTcpListener::bind("127.0.0.1:0").expect("another listener");
        let address = other.local_addr().expect("other address").to_string();
        let error = adopt_listener(owned, &address, "API").expect_err("wrong address");
        assert!(matches!(error, Error::Config(_)), "{error}");
    }
}
