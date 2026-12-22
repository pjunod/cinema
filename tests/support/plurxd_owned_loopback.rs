/// A loopback singleton config whose Raft and API ports the test owns for as
/// long as the config, or any clone of it, lives.
///
/// Reading a port from a bound listener and dropping it lets any other socket
/// on the host, another test's in this process included, take that port
/// before the voter binds it again; the voter then fails with "Address
/// already in use". Here nothing is dropped: the sockets live in
/// `config.cluster.listeners`, which lends them to every voter start.
#[cfg(test)]
pub(crate) fn owned_cluster_config(data_dir: &std::path::Path) -> plurx_core::config::Config {
    let raft = std::net::TcpListener::bind("127.0.0.1:0").expect("owned Raft port");
    let api = std::net::TcpListener::bind("127.0.0.1:0").expect("owned API port");
    let mut config = plurx_core::config::Config::default();
    config.storage.data_dir = data_dir.into();
    config.cluster.raft_bind = raft.local_addr().expect("owned Raft address");
    config.cluster.api_bind = api.local_addr().expect("owned API address");
    config.cluster.listeners = plurx_core::config::ClusterListeners::owned(raft, api);
    config.cluster.advertise_host = "localhost".into();
    config
}

/// An [`owned_cluster_config`] for an in-process daemon test, and the HTTP
/// socket its `server.bind` names.
///
/// The HTTP socket is returned, not dropped, for the test to serve on,
/// through `StartupObservationHttp::from_std_listener` or by converting it
/// for `axum::serve`. The join and artwork origins name the HTTP socket.
#[cfg(test)]
pub(crate) fn owned_loopback_config(
    data_dir: &std::path::Path,
) -> (plurx_core::config::Config, std::net::TcpListener) {
    let http = std::net::TcpListener::bind("127.0.0.1:0").expect("owned HTTP port");
    let mut config = owned_cluster_config(data_dir);
    config.server.bind = http.local_addr().expect("owned HTTP address");
    config.cluster.join_url = format!("http://{}", config.server.bind);
    config.cluster.artwork_url = config.cluster.join_url.clone();
    (config, http)
}
