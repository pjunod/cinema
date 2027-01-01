//! The designated key holder and the replicated share records, against a
//! loopback stand-in for the Tailscale control API and cluster members that
//! answer in this process.
use super::*;
use axum::{
    extract::{Path as Route, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, post},
    Json, Router,
};
use std::sync::Arc;

pub(crate) const KEY_A: &str = "tskey-api-account-a";
const KEY_B: &str = "tskey-api-account-b";

#[derive(Default)]
pub(crate) struct Api {
    /// Each accepted key's device listing.
    pub(crate) listings: BTreeMap<&'static str, Vec<Value>>,
    /// Answer every listing with this status instead.
    listing_status: Option<u16>,
    /// The open device invites, by ID, with their device.
    invites: BTreeMap<String, String>,
    calls: Vec<String>,
    /// Refuse to end any share.
    keep_shares: bool,
    /// Invites whose own address answers 400, listed or not.
    broken: BTreeSet<String>,
    /// What they answer instead of 400.
    broken_with: Option<StatusCode>,
    /// Answer a lookup of the key itself with this status instead.
    key_status: Option<StatusCode>,
    /// How long a created share takes to be answered.
    share_delay: std::time::Duration,
    /// The login of the user who owns each key, when Tailscale tells.
    pub(crate) logins: BTreeMap<&'static str, &'static str>,
    /// Each link someone sent: the status its acceptance answers with, and the
    /// device it really shares.
    pub(crate) offers: BTreeMap<String, (u16, String)>,
    /// Runs when Tailscale has created a share, before it answers.
    on_share: Option<Box<dyn FnOnce() + Send>>,
}
impl Api {
    /// Give KEY_A's devices to `owner`, and the key itself to `login`.
    fn owned_by(&mut self, owner: &str, login: Option<&'static str>) {
        for row in self.listings.get_mut(KEY_A).expect("listing") {
            row["user"] = json!(owner);
        }
        self.logins.remove(KEY_A);
        self.logins.extend(login.map(|login| (KEY_A, login)));
    }
}
pub(crate) type Shared = Arc<Mutex<Api>>;
const OWNER: &str = "owner@example.com";

pub(crate) fn device(id: &str, host: &str, tailnet: &str, ip: &str) -> Value {
    json!({"id":id,"nodeId":format!("n{id}"),"name":format!("{host}.{tailnet}.ts.net"),"addresses":[ip]})
}
fn bearer(headers: &HeaderMap) -> String {
    headers["authorization"]
        .to_str()
        .expect("bearer")
        .trim_start_matches("Bearer ")
        .to_owned()
}
async fn serve_api(api: Shared) -> String {
    async fn listing(
        State(api): State<Shared>,
        headers: HeaderMap,
    ) -> std::result::Result<Json<Value>, StatusCode> {
        let mut api = api.lock().expect("api");
        api.calls.push("list".into());
        if let Some(status) = api.listing_status {
            return Err(StatusCode::from_u16(status).expect("status"));
        }
        let key = bearer(&headers);
        let rows = api
            .listings
            .get(key.as_str())
            .ok_or(StatusCode::UNAUTHORIZED)?;
        Ok(Json(json!({ "devices": rows })))
    }
    async fn invite(
        State(api): State<Shared>,
        Route(id): Route<String>,
    ) -> std::result::Result<Json<Value>, StatusCode> {
        let mut api = api.lock().expect("api");
        api.calls.push(format!("get {id}"));
        if api.broken.contains(&id) {
            return Err(api.broken_with.unwrap_or(StatusCode::BAD_REQUEST));
        }
        let known = api.invites.contains_key(&id);
        known
            .then(|| Json(json!({"id":id,"accepted":false})))
            .ok_or(StatusCode::NOT_FOUND)
    }
    async fn invites(State(api): State<Shared>, Route(device): Route<String>) -> Json<Value> {
        let mut api = api.lock().expect("api");
        api.calls.push(format!("invites {device}"));
        let rows = api.invites.iter().filter(|(_, on)| **on == device);
        Json(
            rows.map(|(id, _)| json!({"id":id,"accepted":false}))
                .collect(),
        )
    }
    async fn revoke(
        State(api): State<Shared>,
        Route(id): Route<String>,
    ) -> (StatusCode, Json<Value>) {
        let mut api = api.lock().expect("api");
        api.calls.push(format!("delete {id}"));
        if api.keep_shares {
            return (StatusCode::SERVICE_UNAVAILABLE, Json(Value::Null));
        }
        if api.broken.contains(&id) {
            let message = format!("invite {id} on 1234567 is\nbusy with {KEY_A}");
            return (StatusCode::BAD_REQUEST, Json(json!({"message":message})));
        }
        let status = match api.invites.remove(&id) {
            Some(_) => StatusCode::OK,
            None => StatusCode::NOT_FOUND,
        };
        (status, Json(Value::Null))
    }
    async fn share(State(api): State<Shared>, Route(device): Route<String>) -> Json<Value> {
        let (id, delay) = {
            let mut api = api.lock().expect("api");
            api.calls.push(format!("share {device}"));
            let id = format!("{}", 900 + api.invites.len());
            api.invites.insert(id.clone(), device);
            if let Some(meanwhile) = api.on_share.take() {
                meanwhile();
            }
            (id, api.share_delay)
        };
        tokio::time::sleep(delay).await;
        Json(
            json!([{"id":id,"inviteUrl":format!("https://login.tailscale.com/admin/invite/code{id}")}]),
        )
    }
    async fn remove_device(State(api): State<Shared>, Route(id): Route<String>) -> StatusCode {
        let mut api = api.lock().expect("api");
        api.calls.push(format!("remove {id}"));
        StatusCode::OK
    }
    async fn keep_device(State(api): State<Shared>, Route(id): Route<String>) -> StatusCode {
        let mut api = api.lock().expect("api");
        api.calls.push(format!("keep {id}"));
        StatusCode::OK
    }
    async fn mint(State(api): State<Shared>) -> Json<Value> {
        api.lock().expect("api").calls.push("mint".into());
        Json(json!({"key":"tskey-auth-kExample-0123"}))
    }
    async fn key(
        State(api): State<Shared>,
        headers: HeaderMap,
    ) -> std::result::Result<Json<Value>, StatusCode> {
        let mut api = api.lock().expect("api");
        api.calls.push("key".into());
        if let Some(status) = api.key_status {
            return Err(status);
        }
        let known = api.logins.contains_key(bearer(&headers).as_str());
        known
            .then(|| Json(json!({"id":"account","userId":"uOwner"})))
            .ok_or(StatusCode::NOT_FOUND)
    }
    async fn user(State(api): State<Shared>, headers: HeaderMap) -> Json<Value> {
        let api = api.lock().expect("api");
        Json(json!({"loginName":api.logins[bearer(&headers).as_str()]}))
    }
    async fn accept(
        State(api): State<Shared>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> std::result::Result<Json<Value>, StatusCode> {
        let mut api = api.lock().expect("api");
        let link = body["invite"].as_str().expect("link").to_owned();
        api.calls.push(format!("accept {link}"));
        let key = bearer(&headers);
        let login = api.logins[key.as_str()];
        let offer = api.offers.get_mut(&link).ok_or(StatusCode::NOT_FOUND)?;
        let (status, name) = offer.clone();
        // A link works once.
        offer.0 = 410;
        if status == 410 {
            return Err(StatusCode::GONE);
        }
        let mut shared = device("77", "x", "tail-x", "100.64.7.7");
        shared["name"] = json!(name);
        shared["isExternal"] = json!(true);
        let listing = api.listings.get_mut(key.as_str()).expect("listing");
        listing.push(shared);
        if status != 200 {
            return Err(StatusCode::from_u16(status).expect("status"));
        }
        Ok(Json(
            json!({"device":{"fqdn":name},"acceptedBy":{"loginName":login}}),
        ))
    }
    let app = Router::new()
        .route("/tailnet/-/devices", get(listing))
        .route("/tailnet/-/keys/{id}", get(key))
        .route("/users/{id}", get(user))
        .route("/device-invites/-/accept", post(accept))
        .route("/device-invites/{id}", get(invite).merge(delete(revoke)))
        .route("/device/{id}/device-invites", get(invites).post(share))
        .route("/device/{id}", delete(remove_device))
        .route("/device/{id}/key", post(keep_device))
        .route("/tailnet/-/keys", post(mint))
        .with_state(api);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback control API");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("control API") });
    format!("http://{address}/")
}

/// Cluster nodes over one store, each with its own data directory.
pub(crate) struct Cluster {
    pub(crate) root: tempfile::TempDir,
    store: Arc<plurx_core::store::SqliteStore>,
    pub(crate) api: Shared,
    base: String,
}
impl Cluster {
    fn database(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.root.path().join("store.sqlite")).expect("database")
    }
    pub(crate) async fn new() -> Self {
        let root = tempfile::tempdir().expect("fixture root");
        let store = plurx_core::store::SqliteStore::open(&root.path().join("store.sqlite"))
            .expect("fixture store");
        let api = Shared::default();
        {
            let mut api = api.lock().expect("api");
            api.listings
                .insert(KEY_A, vec![device("11", "cinema", "tail-a", "100.64.1.2")]);
            api.listings
                .insert(KEY_B, vec![device("22", "other", "tail-b", "100.64.9.9")]);
        }
        let base = serve_api(Arc::clone(&api)).await;
        Self {
            root,
            store: Arc::new(store),
            api,
            base,
        }
    }
    pub(crate) fn node(&self, name: &str, clustered: bool) -> AppState {
        let root = self.root.path().join(name);
        std::fs::create_dir_all(&root).expect("node directory");
        let dirs = crate::dirs::Dirs {
            artwork: root.join("artwork"),
            transcode: root.join("transcode"),
            cache: root.join("cache"),
            subs: root.join("subs"),
            runtime_cache: root.join("runtime"),
            renditions: root.join("renditions"),
        };
        let mut state = crate::test_state::new(
            format!("Cinema {name}"),
            Arc::clone(&self.store) as Arc<dyn plurx_core::store::Store>,
            dirs,
            name.to_owned(),
            Default::default(),
            Default::default(),
            Arc::new(crate::logbuf::LogBuffer::new(64)),
        );
        state.sharing = Arc::new(crate::sharing::SharingManager::new(
            Arc::clone(&state.sharing.key),
            root.join("sharing-tls"),
            Default::default(),
        ));
        *state.sharing.network_fixture.lock().expect("fixture") = crate::sharing::NetworkFixture {
            api: Some(self.base.clone()),
            clustered: Some(clustered),
            issue_timeout: None,
            member_reply: None,
            members: Vec::new(),
            alone: false,
        };
        state
    }
    pub(crate) fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.api.lock().expect("api").calls)
    }
    fn listing_status(&self, status: Option<u16>) {
        self.api.lock().expect("api").listing_status = status;
    }
    async fn holder(&self) -> Option<String> {
        use plurx_core::store::SettingsStore;
        self.store.get_setting(HOLDER).await.expect("holder")
    }
}
pub(crate) fn joined(state: &AppState, member: &AppState) {
    state
        .sharing
        .network_fixture
        .lock()
        .expect("fixture")
        .members
        .push(member.clone());
}
async fn jobs(state: &AppState) -> Result<Vec<Job>> {
    Ok(records(state).await?.jobs)
}
/// The record exactly as given, over whatever is stored.
async fn store_job(state: &AppState, job: &Job) -> Result<()> {
    write(state, job).await
}
/// A key saved by a release from before the designation existed.
async fn legacy_key(state: &AppState, key: &str) {
    let sealed = seal_authorization(state, &Secret::from_cleartext(key))
        .await
        .expect("sealed key");
    sharing_host::write_json(
        &authorization_path(state).expect("key path"),
        &json!({ "sealed": sealed }),
    )
    .expect("legacy key file");
}
pub(crate) fn keyed(state: &AppState) -> bool {
    authorization_path(state).expect("key path").exists()
}
fn share(device: &str, id: &str) -> Share {
    Share {
        device: device.into(),
        id: id.into(),
    }
}
/// A completed job file waiting for cleanup, as earlier releases wrote it.
fn legacy_file(state: &AppState, attempting: Option<&str>, shares: Vec<Share>) -> (Uuid, PathBuf) {
    let invitation = Uuid::new_v4();
    let path = directory(state)
        .expect("record directory")
        .join(format!("{invitation}.json"));
    sharing_host::write_json(
        &path,
        &LegacyJob {
            invitation,
            created_at_ms: 7,
            cleanup: true,
            completed: true,
            authorization: "synthetic sealed credential".into(),
            attempting: attempting.map(str::to_owned),
            shares,
        },
    )
    .expect("legacy record");
    (invitation, path)
}
fn record(tailnet: Option<&str>, attempting: Option<&str>, shares: Vec<Share>) -> Job {
    Job {
        invitation: Uuid::new_v4(),
        created_at_ms: 7,
        cleanup: true,
        completed: true,
        attempting: attempting.map(str::to_owned),
        shares,
        tailnet: tailnet.map(str::to_owned),
        origin_node: "node-a".into(),
        device_names: BTreeMap::new(),
    }
}
pub(crate) fn last_error(state: &AppState) -> Option<&'static str> {
    let problem = state.sharing.network_invite_error.lock();
    let problem = problem.expect("cleanup error");
    problem.as_ref().map(|problem| problem.code)
}
pub(crate) async fn authorize(state: &AppState, key: &str) -> Result<()> {
    authorization(state, Secret::from_cleartext(key)).await
}

#[tokio::test]
async fn saving_a_key_moves_the_designation_and_the_old_holder_discards_its_own() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    joined(&a, &b);
    authorize(&a, KEY_A).await.expect("first key");
    assert_eq!(cluster.holder().await.as_deref(), Some("node-a"));
    assert!(holds_authorization(&a).await);

    authorize(&b, KEY_A).await.expect("key moves");
    assert_eq!(cluster.holder().await.as_deref(), Some("node-b"));
    // Not the holder from this moment, though its key is still on disk.
    assert!(keyed(&a));
    assert!(!holds_authorization(&a).await);
    assert!(holds_authorization(&b).await);

    pass(&a).await;
    pass(&b).await;
    assert!(!keyed(&a));
    assert!(keyed(&b));
    assert_eq!(last_error(&a), None);
}

const EXPIRED: &str = "tskey-api-expired";

#[tokio::test]
async fn an_open_designation_is_claimed_once_and_never_during_an_outage() {
    let cluster = Cluster::new().await;
    let b = cluster.node("node-b", true);
    let c = cluster.node("node-c", true);
    joined(&c, &b);
    legacy_key(&b, KEY_A).await;
    legacy_key(&c, KEY_A).await;
    cluster.listing_status(Some(503));
    pass(&b).await;
    assert_eq!(cluster.holder().await, None, "an outage claims nothing");
    cluster.listing_status(None);
    pass(&b).await;
    pass(&c).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-b"));
    assert!(keyed(&b) && !keyed(&c));
}

#[tokio::test]
async fn a_refused_key_claims_an_open_designation_and_every_member_says_so() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    joined(&b, &a);
    legacy_key(&a, EXPIRED).await;
    pass(&a).await;
    observe(&a).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-a"));
    let holder = status(&a).await.expect("status");
    let member = status(&b).await.expect("status");
    for answer in [&holder, &member] {
        assert_eq!(answer["configured"], true);
        assert_eq!(answer["holder_node_id"], "node-a");
        assert_eq!(answer["observation_error"], UNAUTHORIZED);
        assert_eq!(answer["last_error"], Value::Null);
    }
}

#[tokio::test]
async fn an_accepted_key_replaces_only_a_holder_whose_key_is_refused() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    joined(&a, &b);
    legacy_key(&a, EXPIRED).await;
    legacy_key(&b, KEY_A).await;
    pass(&a).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-a"));

    // Not a member it can reach, then one that has not checked its key yet.
    pass(&b).await;
    joined(&b, &a);
    pass(&b).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-a"));
    assert!(keyed(&b), "nothing is decided about a silent holder");

    // The holder cannot reach Tailscale: that says nothing about its key.
    cluster.listing_status(Some(503));
    observe(&a).await;
    cluster.listing_status(None);
    pass(&b).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-a"));
    assert!(keyed(&b));

    observe(&a).await;
    // Nor does an outage while this node checks its own.
    cluster.listing_status(Some(503));
    pass(&b).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-a"));
    cluster.listing_status(None);
    pass(&b).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-b"));
    pass(&a).await;
    assert!(!keyed(&a) && keyed(&b));

    // A holder that works is never replaced.
    legacy_key(&a, KEY_A).await;
    pass(&a).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-b"));
    assert!(!keyed(&a));
}

/// As if the member had been missed for the whole grace period.
fn grace_passes(state: &AppState) {
    let mut absent = state.sharing.network_holder_absent.lock().expect("absent");
    absent.as_mut().expect("the holder is missed").1 -=
        crate::sharing_handoff::DEPARTED_GRACE_MS as i64;
}

#[tokio::test]
async fn a_holder_that_left_the_cluster_is_released_after_the_grace_period() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    let c = cluster.node("node-c", true);
    authorize(&a, KEY_A).await.expect("holder");
    legacy_key(&b, KEY_A).await;

    // Without a roster nobody can be said to have left.
    pass(&b).await;
    assert!(b
        .sharing
        .network_holder_absent
        .lock()
        .expect("absent")
        .is_none());
    assert_eq!(
        status(&b).await.expect("status")["holder_in_cluster"],
        Value::Null
    );

    joined(&b, &c);
    pass(&b).await;
    let answer = status(&b).await.expect("status");
    assert_eq!(answer["holder_in_cluster"], false);
    assert_eq!(answer["holder_reachable"], false);
    assert!(keyed(&b), "never discarded for a node that left");

    // Back within the grace period: it starts again.
    joined(&b, &a);
    pass(&b).await;
    assert!(b
        .sharing
        .network_holder_absent
        .lock()
        .expect("absent")
        .is_none());
    crate::sharing_handoff::forget_status(&b).await;
    assert_eq!(status(&b).await.expect("status")["holder_in_cluster"], true);

    // Gone for good; a member without a key is enough to notice.
    joined(&c, &b);
    pass(&c).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-a"));
    grace_passes(&c);
    pass(&c).await;
    assert_eq!(cluster.holder().await, None);
    legacy_key(&b, KEY_A).await;
    pass(&b).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-b"));
}

#[tokio::test]
async fn a_newer_holder_is_not_released_for_the_one_that_left() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    let c = cluster.node("node-c", true);
    joined(&c, &b);
    authorize(&a, KEY_A).await.expect("holder");
    pass(&c).await;
    grace_passes(&c);
    authorize(&b, KEY_A).await.expect("linked again");
    pass(&c).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-b"));
}

#[tokio::test]
async fn a_server_outside_a_cluster_is_its_own_holder() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    let status = status(&a).await.expect("status");
    assert_eq!(status["scope"], "server");
    assert_eq!(status["configured"], false);
    assert_eq!(status["holder_node_id"], Value::Null);
    assert_eq!(status["holder_reachable"], Value::Null);
    legacy_key(&a, KEY_A).await;
    let (moved, file) = legacy_file(&a, None, vec![share("11", "500")]);
    cluster
        .api
        .lock()
        .expect("api")
        .invites
        .insert("500".into(), "11".into());
    pass(&a).await;
    assert!(keyed(&a) && !file.exists());
    assert_eq!(cluster.holder().await, None, "no designation is needed");
    assert!(jobs(&a)
        .await
        .expect("records")
        .iter()
        .all(|job| job.invitation != moved));
    assert!(cluster.calls().contains(&"delete 500".to_owned()));
    let status = super::status(&a).await.expect("status");
    assert_eq!(status["configured"], true);
    assert_eq!(status["holder_node_id"], "node-a");
    assert_eq!(status["holder_reachable"], Value::Null);
}

#[tokio::test]
async fn a_record_file_is_deleted_only_after_the_store_holds_it() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    joined(&a, &b);
    authorize(&b, KEY_A).await.expect("holder");
    legacy_key(&a, KEY_A).await;
    let (invitation, file) = legacy_file(&a, Some("11"), vec![share("11", "500")]);

    let database =
        rusqlite::Connection::open(cluster.root.path().join("store.sqlite")).expect("database");
    database
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON settings
             WHEN NEW.key LIKE 'sharing.network.job.%'
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .expect("inject a failing store");
    pass(&a).await;
    assert!(file.exists(), "the store refused the record");
    assert!(keyed(&a), "the key waits for the records");
    assert_eq!(last_error(&a), Some(AUTHORITY));
    database
        .execute_batch("DROP TRIGGER refuse;")
        .expect("store recovers");

    // Interrupted after the store write: the file is still there.
    let copy = std::fs::read(&file).expect("record file");
    pass(&a).await;
    assert!(!file.exists() && !keyed(&a));
    let moved = jobs(&b).await.expect("records");
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].invitation, invitation);
    assert_eq!(moved[0].tailnet.as_deref(), Some("tail-a.ts.net"));
    assert_eq!(moved[0].origin_node, "node-a");
    assert_eq!(moved[0].attempting.as_deref(), Some("11"));
    let private = |path: &PathBuf| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .expect("private file");
        }
    };
    std::fs::write(&file, copy).expect("file survived the crash");
    private(&file);
    pass(&a).await;
    assert!(!file.exists());
    assert_eq!(
        jobs(&b).await.expect("records"),
        moved,
        "the stored record is kept as it is"
    );
}

#[tokio::test]
async fn an_outage_defers_the_move_instead_of_losing_the_tailnet() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    legacy_key(&a, KEY_A).await;
    let (_, file) = legacy_file(&a, None, vec![share("11", "500")]);
    cluster.listing_status(Some(500));
    pass(&a).await;
    assert!(file.exists());
    assert_eq!(last_error(&a), Some("sharing_network_unavailable"));
}

/// The reported cluster: one node's records retried forever because their
/// device had been removed from the tailnet.
#[tokio::test]
async fn shares_and_unknown_outcomes_of_a_removed_device_are_finished() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    legacy_key(&a, KEY_A).await;
    legacy_key(&b, KEY_A).await;
    legacy_file(&b, None, vec![share("99", "501")]);
    legacy_file(&b, Some("99"), vec![]);
    legacy_file(&b, Some("99"), vec![share("99", "502")]);

    pass(&a).await;
    pass(&b).await;
    assert_eq!(cluster.holder().await.as_deref(), Some("node-a"));
    assert_eq!(jobs(&a).await.expect("records").len(), 3);
    cluster.calls();
    pass(&a).await;
    assert!(jobs(&a).await.expect("records").is_empty());
    assert_eq!(
        cluster.calls(),
        ["list"],
        "one listing and no call per share"
    );
    let status = account_status(&a).await;
    assert_eq!(status.pending_cleanup, Some(0));
    assert_eq!(status.unknown_outcomes, Some(0));
    assert_eq!(status.last_error, None);
    assert!(status.stranded.is_empty());
}

#[tokio::test]
async fn a_present_device_keeps_its_unknown_outcome_and_loses_only_ended_shares() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    authorize(&a, KEY_A).await.expect("holder");
    cluster
        .api
        .lock()
        .expect("api")
        .invites
        .insert("500".into(), "11".into());
    // Unknown tailnet, but one of its devices is the key's own.
    let job = record(
        None,
        Some("11"),
        vec![share("11", "500"), share("99", "501")],
    );
    store_job(&a, &job).await.expect("record");
    pass(&a).await;
    let left = jobs(&a).await.expect("records");
    assert_eq!(left.len(), 1);
    assert!(left[0].shares.is_empty());
    assert_eq!(left[0].attempting.as_deref(), Some("11"));
    assert_eq!(left[0].tailnet.as_deref(), Some("tail-a.ts.net"));
    let calls = cluster.calls();
    assert!(calls.contains(&"delete 500".to_owned()));
    assert!(!calls.iter().any(|call| call.ends_with("501")));
}

#[tokio::test]
async fn an_ended_invite_answered_with_400_is_finished_by_its_devices_list() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    authorize(&a, KEY_A).await.expect("holder");
    {
        let mut api = cluster.api.lock().expect("api");
        api.broken = ["500".to_owned()].into();
        api.owned_by("Owner@Example.com", Some(OWNER));
    }
    let job = record(Some("tail-a.ts.net"), None, vec![share("11", "500")]);
    store_job(&a, &job).await.expect("record");
    cluster.calls();
    pass(&a).await;
    assert!(jobs(&a).await.expect("records").is_empty());
    assert_eq!(last_error(&a), None);
    let calls = cluster.calls();
    assert!(calls.contains(&"invites 11".to_owned()));
    assert!(!calls.contains(&"delete 500".to_owned()));
    // Nor does one that is still open keep a new key out.
    let open = Job {
        cleanup: false,
        tailnet: Some("tail-a.ts.net".into()),
        ..record(None, None, vec![share("11", "500")])
    };
    store_job(&a, &open).await.expect("open record");
    authorize(&a, KEY_A).await.expect("renewed key");
}

/// Another user of the tailnet may be shown fewer invites, so what their key
/// does not list may still give the recipient access.
#[tokio::test]
async fn a_missing_invite_proves_nothing_unless_the_keys_user_owns_the_device() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    authorize(&a, KEY_A).await.expect("holder");
    let job = record(Some("tail-a.ts.net"), None, vec![share("11", "500")]);
    store_job(&a, &job).await.expect("record");
    // Another user's key, a key whose user is unknown, a device no user owns.
    for (login, tags) in [
        (Some("other@example.com"), json!([])),
        (None, json!([])),
        (Some(OWNER), json!(["tag:server"])),
    ] {
        {
            let mut api = cluster.api.lock().expect("api");
            api.broken = ["500".to_owned()].into();
            api.owned_by(OWNER, login);
            api.listings.get_mut(KEY_A).expect("listing")[0]["tags"] = tags;
        }
        set_swept(&a, Swept::default());
        cleanup(&a).await.expect("nothing to retry");
        let left = jobs(&a).await.expect("records");
        assert_eq!(left, std::slice::from_ref(&job), "{login:?}");
        // The administrator decides, and it is not asked about every pass.
        let stranded = account_status(&a).await.stranded;
        assert_eq!(stranded.len(), 1, "{login:?}");
        assert_eq!(stranded[0].reason, Reason::UnknownOutcome);
        cluster.calls();
        cleanup(&a).await.expect("nothing to retry");
        assert_eq!(cluster.calls(), [""; 0]);
    }
    discard(&a, job.invitation).await.expect("discarded");
    assert!(jobs(&a).await.expect("records").is_empty());
    // Nor does it let a new key pass over a share that is still open.
    let open = Job {
        invitation: open_invitation(&a).await.id,
        cleanup: false,
        ..record(Some("tail-a.ts.net"), None, vec![share("11", "500")])
    };
    store_job(&a, &open).await.expect("open record");
    assert_eq!(authorize(&a, KEY_A).await, Err(UNAVAILABLE));
    assert_eq!(
        discard(&a, open.invitation).await,
        Err("sharing_network_not_stranded")
    );
    {
        let mut api = cluster.api.lock().expect("api");
        api.owned_by(OWNER, Some(OWNER));
        api.listings.get_mut(KEY_A).expect("listing")[0]["tags"] = json!([]);
    }
    authorize(&a, KEY_A).await.expect("the share is over");
}

/// A lookup of the key's user that Tailscale limits decides nothing.
#[tokio::test]
async fn a_rate_limited_owner_lookup_ends_the_pass_and_strands_nothing() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    authorize(&a, KEY_A).await.expect("holder");
    {
        let mut api = cluster.api.lock().expect("api");
        api.broken = ["500".to_owned(), "501".to_owned()].into();
        api.owned_by(OWNER, Some(OWNER));
        api.key_status = Some(StatusCode::TOO_MANY_REQUESTS);
    }
    let shares = vec![share("11", "500"), share("11", "501")];
    let job = record(Some("tail-a.ts.net"), None, shares);
    store_job(&a, &job).await.expect("record");
    cluster.calls();
    let failed = cleanup(&a).await.expect_err("limited");
    assert_eq!(failed.refused.and_then(|r| r.status), Some(429));
    assert_eq!(cluster.calls(), ["list", "get 500", "invites 11", "key"]);
    assert_eq!(jobs(&a).await.expect("records"), [job]);
    assert!(account_status(&a).await.stranded.is_empty());
}

#[tokio::test]
async fn a_share_tailscale_will_not_end_keeps_no_other_and_says_why() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    authorize(&a, KEY_A).await.expect("holder");
    {
        let mut api = cluster.api.lock().expect("api");
        for id in ["500", "501", "502"] {
            api.invites.insert(id.into(), "11".into());
        }
        api.broken = ["500".to_owned()].into();
    }
    let stuck = record(
        Some("tail-a.ts.net"),
        None,
        vec![share("11", "500"), share("11", "501")],
    );
    let other = record(Some("tail-a.ts.net"), None, vec![share("11", "502")]);
    store_job(&a, &stuck).await.expect("record");
    store_job(&a, &other).await.expect("record");
    pass(&a).await;
    let left = jobs(&a).await.expect("records");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].shares, [share("11", "500")]);
    let page = super::status(&a).await.expect("status");
    assert_eq!(page["last_error"], json!("sharing_network_unavailable"));
    assert_eq!(page["last_error_status"], json!(400));
    assert_eq!(
        page["last_error_message"],
        json!("invite # on # is busy with #")
    );

    cluster.api.lock().expect("api").broken.clear();
    pass(&a).await;
    assert!(jobs(&a).await.expect("records").is_empty());
    let page = super::status(&a).await.expect("status");
    assert_eq!(page["last_error"], Value::Null);
    assert_eq!(page["last_error_message"], Value::Null);
}

#[tokio::test]
async fn only_a_refusal_of_the_account_or_an_outage_stops_a_pass() {
    for (status, reaches_the_next) in [
        (StatusCode::FORBIDDEN, true),
        (StatusCode::UNAUTHORIZED, false),
        (StatusCode::TOO_MANY_REQUESTS, false),
        (StatusCode::BAD_GATEWAY, false),
    ] {
        let cluster = Cluster::new().await;
        let a = cluster.node("node-a", true);
        authorize(&a, KEY_A).await.expect("holder");
        {
            let mut api = cluster.api.lock().expect("api");
            for id in ["500", "501"] {
                api.invites.insert(id.into(), "11".into());
            }
            api.broken = ["500".to_owned()].into();
            api.broken_with = Some(status);
        }
        let shares = vec![share("11", "500"), share("11", "501")];
        let job = record(Some("tail-a.ts.net"), None, shares);
        store_job(&a, &job).await.expect("record");
        cluster.calls();
        pass(&a).await;
        let deleted = cluster.calls().contains(&"delete 501".to_owned());
        assert_eq!(deleted, reaches_the_next, "{status}");
        let left = account_status(&a).await.last_error_status;
        assert_eq!(left, Some(status.as_u16()));
    }
}

#[tokio::test]
async fn a_failed_listing_finishes_nothing() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    authorize(&a, KEY_A).await.expect("holder");
    let job = record(Some("tail-a.ts.net"), Some("99"), vec![share("99", "501")]);
    store_job(&a, &job).await.expect("record");
    cluster.listing_status(Some(503));
    pass(&a).await;
    assert_eq!(jobs(&a).await.expect("records"), [job]);
    assert_eq!(last_error(&a), Some("sharing_network_unavailable"));
    assert!(account_status(&a).await.stranded.is_empty());
    let failed = cleanup(&a).await.expect_err("listing still fails");
    assert_eq!(
        failed.refused,
        Some(Refused {
            code: "sharing_network_unavailable",
            status: Some(503),
            route: "GET tailnet/-/devices".into(),
            message: None,
        })
    );
}

#[tokio::test]
async fn another_tailnets_records_are_stranded_untouched_and_not_an_error() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    authorize(&a, KEY_A).await.expect("holder");
    let foreign = record(Some("tail-b.ts.net"), Some("22"), vec![share("22", "501")]);
    let unknown = record(None, None, vec![share("99", "502")]);
    let foreign = Job {
        device_names: [("22".to_owned(), "other.tail-b.ts.net".to_owned())].into(),
        ..foreign
    };
    store_job(&a, &foreign).await.expect("record");
    store_job(&a, &unknown).await.expect("record");
    cluster.calls();
    pass(&a).await;
    let mut kept = jobs(&a).await.expect("records");
    kept.sort_by_key(|job| job.tailnet.is_none());
    assert_eq!(kept, [foreign.clone(), unknown.clone()]);
    assert!(cluster.calls().iter().all(|call| call == "list"));
    let status = account_status(&a).await;
    assert_eq!(status.last_error, None);
    assert_eq!(status.pending_cleanup, Some(2));
    let row = status
        .stranded
        .iter()
        .find(|row| row.invitation_id == foreign.invitation)
        .expect("foreign record");
    assert_eq!(row.tailnet.as_deref(), Some("tail-b.ts.net"));
    assert_eq!(status.stranded.len(), 2);
    // What any page is told: nothing failed, two records need the owner.
    let page = super::status(&a).await.expect("status");
    assert_eq!(page["last_error"], Value::Null);
    let devices = |id: Uuid| {
        page["stranded"]
            .as_array()
            .expect("stranded")
            .iter()
            .find(|row| row["invitation_id"] == json!(id))
            .expect("row")["devices"]
            .clone()
    };
    assert_eq!(
        devices(foreign.invitation),
        json!([{"id":"22","name":"other.tail-b.ts.net"}])
    );
    assert_eq!(
        devices(unknown.invitation),
        json!([{"id":"99","name":null}])
    );

    // A renewed key for the same account is not kept out by them.
    authorize(&a, KEY_A).await.expect("renewed key");
}

#[tokio::test]
async fn only_a_stranded_record_can_be_discarded_and_from_any_member() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    joined(&b, &a);
    authorize(&a, KEY_A).await.expect("holder");
    let stranded = record(Some("tail-b.ts.net"), None, vec![share("22", "501")]);
    let finishable = record(Some("tail-a.ts.net"), None, vec![share("11", "500")]);
    let live = Job {
        cleanup: false,
        ..record(Some("tail-b.ts.net"), None, vec![share("22", "503")])
    };
    for job in [&stranded, &finishable, &live] {
        store_job(&a, job).await.expect("record");
    }
    let owner = format!("{INVITE_PREFIX}501");
    a.store
        .put_setting(&owner, &stranded.invitation.to_string())
        .await
        .expect("owner");
    assert_eq!(
        discard_here(&a, finishable.invitation).await,
        Err("sharing_network_not_stranded")
    );
    assert_eq!(
        discard_here(&a, live.invitation).await,
        Err("sharing_network_not_stranded")
    );
    assert_eq!(
        discard_here(&a, Uuid::new_v4()).await,
        Err("sharing_not_found")
    );
    cluster.listing_status(Some(503));
    assert_eq!(
        discard_here(&a, stranded.invitation).await,
        Err("sharing_network_unavailable")
    );
    cluster.listing_status(None);
    discard(&b, stranded.invitation).await.expect("discarded");
    assert_eq!(jobs(&a).await.expect("records").len(), 2);
    assert_eq!(a.store.get_setting(&owner).await.expect("owner"), None);
}

#[tokio::test]
async fn every_member_answers_with_the_holders_status() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    let nobody = status(&b).await.expect("status");
    assert_eq!(nobody["configured"], false);
    assert_eq!(nobody["scope"], "cluster");
    assert_eq!(nobody["holder_node_id"], Value::Null);
    assert_eq!(nobody["holder_reachable"], false);

    authorize(&a, KEY_A).await.expect("holder");
    store_job(
        &a,
        &record(Some("tail-b.ts.net"), Some("22"), vec![share("22", "501")]),
    )
    .await
    .expect("record");
    pass(&a).await;
    observe(&a).await;

    let mut away = status(&b).await.expect("status");
    assert_eq!(away["configured"], true);
    assert_eq!(away["holder_node_id"], "node-a");
    assert_eq!(away["holder_reachable"], false);
    assert_eq!(away["pending_cleanup"], Value::Null);
    assert_eq!(away["unknown_outcomes"], Value::Null);
    assert_eq!(away["shares"], json!([]));

    assert_eq!(away["holder_in_cluster"], Value::Null);

    joined(&b, &a);
    away["holder_in_cluster"] = json!(true);
    assert_eq!(
        status(&b).await.expect("status"),
        away,
        "a holder that did not answer is not asked again at once"
    );
    crate::sharing_handoff::forget_status(&b).await;
    let holder = status(&a).await.expect("status");
    let mut member = status(&b).await.expect("status");
    assert_eq!(member["node_id"], "node-b");
    member["node_id"] = json!("node-a");
    assert_eq!(member, holder);
    assert_eq!(holder["configured"], true);
    assert_eq!(holder["holder_reachable"], true);
    assert_eq!(holder["tailnet"], "tail-a.ts.net");
    assert_eq!(holder["pending_cleanup"], 1);
    assert_eq!(holder["unknown_outcomes"], 1);
    assert_eq!(
        holder["stranded"][0]["devices"],
        json!([{"id":"22","name":null}])
    );
}

#[tokio::test]
async fn every_member_lists_every_nodes_setup() {
    let cluster = Cluster::new().await;
    let mut a = cluster.node("node-a", true);
    let mut b = cluster.node("node-b", true);
    // One server name for the whole cluster tells no node apart; a node
    // without a machine name still answers with it.
    a.node_hostname = Some("lab6".into());
    b.node_hostname = None;
    joined(&b, &a);
    authorize(&a, KEY_A).await.expect("holder");
    let listed = crate::sharing_handoff::nodes(&b).await;
    let message = b.sharing.status().host_setup.message;
    assert_eq!(
        listed,
        json!({"nodes":[
            {"node_id":"node-b","name":"Cinema node-b","is_self":true,"reachable":true,"holds_key":false,
             "setup_state":"pending","tailscale_online":null,"tailscale":null,"message":message},
            {"node_id":"node-a","name":"lab6","is_self":false,"reachable":true,"holds_key":true,
             "setup_state":"pending","tailscale_online":null,"tailscale":null,"message":message},
        ]})
    );
}

async fn open_invitation(state: &AppState) -> Invitation {
    let endpoint = Endpoint {
        ipv4: "100.64.1.2".parse().expect("address"),
        ipv6: None,
        ts_fqdn: "cinema.tail-a.ts.net".into(),
        port: 32443,
        spki_sha256: "a".repeat(64),
    };
    let library = state
        .store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "Movies".into(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let now = clock_ms();
    let invite = Invitation {
        identity: state.store.sharing_identity(now).await.expect("identity"),
        name: "Cinema".into(),
        endpoints: vec![endpoint],
        id: Uuid::new_v4(),
        secret: plurx_core::sharing::new_secret().expect("secret"),
        expires_at_ms: now + 60_000,
    };
    let created = state
        .store
        .create_share_invitation(plurx_core::sharing::InvitationRecord {
            id: invite.id,
            token_hash: plurx_core::sharing::secret_hash(
                plurx_core::sharing::SecretDomain::Invitation,
                &invite.secret,
            ),
            library_ids: vec![library.id],
            created_at_ms: now,
            expires_at_ms: invite.expires_at_ms,
        })
        .await
        .expect("open invitation");
    assert!(matches!(
        created,
        plurx_core::sharing::MutationOutcome::Applied
    ));
    invite
}

#[tokio::test]
async fn a_member_issues_through_the_holder_only_for_published_endpoints() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-issuer", true);
    let invite = open_invitation(&b).await;
    let (id, secret) = (invite.id, invite.secret.expose().to_owned());
    let refused = Invitation {
        identity: invite.identity.clone(),
        name: invite.name.clone(),
        endpoints: invite.endpoints.clone(),
        id,
        secret: Secret::from_cleartext(secret.clone()),
        expires_at_ms: invite.expires_at_ms,
    };
    let unreachable = Invitation {
        identity: invite.identity.clone(),
        name: invite.name.clone(),
        endpoints: invite.endpoints.clone(),
        id,
        secret: Secret::from_cleartext(secret.clone()),
        expires_at_ms: invite.expires_at_ms,
    };
    authorize(&a, KEY_A).await.expect("holder");
    assert_eq!(issue(&b, unreachable).await.err(), Some(HOLDER_UNREACHABLE));
    // The endpoint is not in the published manifest yet.
    assert_eq!(
        issue_for_member(&a, refused).await.err(),
        Some("sharing_invalid_request")
    );
    assert!(jobs(&a).await.expect("records").is_empty());

    a.store
        .set_sharing_endpoint_manifest(0, invite.endpoints.clone())
        .await
        .expect("published endpoints");
    joined(&b, &a);
    let combined = issue(&b, invite).await.expect("issued by the holder");
    let combined = ConnectionInvitation::parse(&combined).expect("combined invitation");
    let inner = Invitation::parse(&combined.invitation).expect("invitation");
    assert_eq!(inner.id, id);
    assert_eq!(
        inner.secret.expose(),
        secret,
        "the member puts its own secret back"
    );
    assert_eq!(combined.network.len(), 1);
    let job = jobs(&b).await.expect("records").remove(0);
    assert!(job.completed && !job.cleanup && job.attempting.is_none());
    assert_eq!(job.tailnet.as_deref(), Some("tail-a.ts.net"));
    assert_eq!(job.origin_node, "node-a");
    assert_eq!(job.device_names["11"], "cinema.tail-a.ts.net");
    assert_eq!(job.shares.len(), 1);
}

/// Two servers were replaced. Their devices are gone from Tailscale, but the
/// published list still named them, and that refused every new invitation.
#[tokio::test]
async fn an_invitation_is_issued_again_once_departed_servers_addresses_are_dropped() {
    const HOLDER: &str = "75813686-9927-41d0-97e0-18d152f9efa2";
    const MEMBER: &str = "6b98c6cb-8388-48ba-8c2b-69c9dc6fc8a9";
    let cluster = Cluster::new().await;
    let a = cluster.node(HOLDER, true);
    let b = cluster.node(MEMBER, true);
    cluster.api.lock().expect("api").listings.insert(
        KEY_A,
        vec![
            device("11", "cinema-plurx-75813686", "tail-a", "100.64.1.2"),
            device("12", "cinema-plurx-fbde86df", "tail-a", "100.64.1.3"),
        ],
    );
    authorize(&a, KEY_A).await.expect("holder");
    let mut invite = open_invitation(&a).await;
    let endpoint = |host: &str, last: u8| {
        let mut endpoint = invite.endpoints[0].clone();
        endpoint.ts_fqdn = format!("{host}.tail-a.ts.net");
        endpoint.ipv4 = format!("100.64.1.{last}").parse().expect("address");
        endpoint.spki_sha256 = format!("{last:x}").repeat(64);
        endpoint
    };
    // The listing lacks the member's device for now; a member keeps its address.
    let live = endpoint("cinema-plurx-75813686", 2);
    let leaving = endpoint("cinema-plurx-fbde86df", 3);
    let dead = endpoint("cinema-plurx-5deeeebc", 4);
    let member = endpoint("cinema-plurx-6b98c6cb", 5);
    a.store
        .set_sharing_endpoint_manifest(0, vec![live.clone(), leaving.clone(), dead, member.clone()])
        .await
        .expect("published endpoints");
    let published = || async {
        let manifest = a.store.sharing_endpoint_manifest().await;
        manifest.expect("read").expect("manifest").endpoints
    };

    // Without a roster nothing shows who left.
    crate::sharing_handoff::prune_departed(&a).await;
    assert_eq!(published().await.len(), 4);

    joined(&a, &b);
    joined(&b, &a);
    // Only the node that keeps the key acts.
    crate::sharing_handoff::prune_departed(&b).await;
    assert_eq!(published().await.len(), 4);
    // The device of the second departed server still exists.
    crate::sharing_handoff::prune_departed(&a).await;
    assert_eq!(
        published().await,
        [live.clone(), leaving.clone(), member.clone()]
    );

    cluster.api.lock().expect("api").listings.insert(
        KEY_A,
        vec![
            device("11", "cinema-plurx-75813686", "tail-a", "100.64.1.2"),
            device("15", "cinema-plurx-6b98c6cb", "tail-a", "100.64.1.5"),
        ],
    );
    let held = |endpoints: Vec<Endpoint>| Invitation {
        identity: invite.identity.clone(),
        name: invite.name.clone(),
        endpoints,
        id: invite.id,
        secret: Secret::from_cleartext(invite.secret.expose().to_owned()),
        expires_at_ms: invite.expires_at_ms,
    };
    let stale = held(published().await);
    assert_eq!(
        issue_owned(&a, stale, false).await.err(),
        Some("sharing_network_device_mismatch")
    );
    // Tailscale was asked about that device a moment ago.
    cluster.calls();
    crate::sharing_handoff::prune_departed(&a).await;
    assert!(cluster.calls().is_empty());
    assert_eq!(published().await.len(), 3);
    a.sharing
        .departed_addresses
        .lock()
        .expect("asked")
        .as_mut()
        .expect("asked")
        .1 = 0;
    crate::sharing_handoff::prune_departed(&a).await;
    assert_eq!(published().await, [live, member]);
    invite.endpoints = published().await;
    let combined = issue_owned(&a, invite, false).await.expect("issued");
    let combined = ConnectionInvitation::parse(&combined).expect("combined invitation");
    assert_eq!(combined.network.len(), 2);
}

/// Every published server was replaced: the list makes room for the new ones,
/// and gives up its last old address only once one of them is on it.
#[tokio::test]
async fn a_list_of_departed_servers_only_makes_room_and_then_loses_the_last() {
    const HOLDER: &str = "75813686-9927-41d0-97e0-18d152f9efa2";
    let cluster = Cluster::new().await;
    let a = cluster.node(HOLDER, true);
    let b = cluster.node("6b98c6cb-8388-48ba-8c2b-69c9dc6fc8a9", true);
    joined(&a, &b);
    authorize(&a, KEY_A).await.expect("holder");
    let template = open_invitation(&a).await.endpoints.remove(0);
    let endpoint = |name: &str, last: u8| {
        let mut endpoint = template.clone();
        endpoint.ts_fqdn = name.into();
        endpoint.ipv4 = format!("100.64.1.{last}").parse().expect("address");
        endpoint.spki_sha256 = format!("{last:x}").repeat(64);
        endpoint
    };
    let publish = |revision, endpoints| a.store.set_sharing_endpoint_manifest(revision, endpoints);
    let manifest = || async {
        let manifest = a.store.sharing_endpoint_manifest().await;
        manifest.expect("read").expect("manifest")
    };
    let gone = [
        endpoint("cinema-plurx-aaaaaaa1.tail-a.ts.net", 2),
        endpoint("cinema-plurx-aaaaaaa2.tail-a.ts.net", 3),
        endpoint("cinema-plurx-aaaaaaa3.tail-a.ts.net", 4),
        // This key's listing says nothing about another tailnet.
        endpoint("cinema-plurx-aaaaaaa4.tail-b.ts.net", 5),
    ];
    publish(0, gone.to_vec()).await.expect("published");
    // An answer Tailscale did not give shows nothing.
    cluster.listing_status(Some(500));
    crate::sharing_handoff::prune_departed(&a).await;
    assert_eq!(manifest().await.endpoints, gone);
    cluster.listing_status(None);
    crate::sharing_handoff::prune_departed(&a).await;
    assert_eq!(manifest().await.endpoints, gone[3..]);

    let same = gone[..3].to_vec();
    publish(manifest().await.revision, same)
        .await
        .expect("published");
    crate::sharing_handoff::prune_departed(&a).await;
    let last = manifest().await;
    assert_eq!(last.endpoints, gone[2..3]);
    // The last one stays, without asking Tailscale on every pass.
    cluster.calls();
    crate::sharing_handoff::prune_departed(&a).await;
    assert!(cluster.calls().is_empty());
    let live = endpoint("cinema-plurx-75813686.tail-a.ts.net", 6);
    publish(last.revision, vec![last.endpoints[0].clone(), live.clone()])
        .await
        .expect("a member published");
    crate::sharing_handoff::prune_departed(&a).await;
    assert_eq!(manifest().await.endpoints, [live]);
}

/// A server that ran on its computer's own Tailscale left: its name is not a
/// Cinema device's and the computer stays in the tailnet, yet its address goes.
#[tokio::test]
async fn a_departed_servers_recorded_address_goes_whatever_its_name() {
    use crate::sharing_handoff::{
        every_member_records_its_address, purge_departed_addresses, record_address,
        DEPARTED_GRACE_MS,
    };
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    let c = cluster.node("node-c", true);
    let template = open_invitation(&a).await.endpoints.remove(0);
    let endpoint = |name: &str, last: u8| {
        let mut endpoint = template.clone();
        endpoint.ts_fqdn = format!("{name}.tail-a.ts.net");
        endpoint.ipv4 = format!("100.64.1.{last}").parse().expect("address");
        endpoint.spki_sha256 = format!("{last:x}").repeat(64);
        endpoint
    };
    let (mine, left, shared) = (
        endpoint("lab1", 2),
        endpoint("lab3", 3),
        endpoint("lab2", 4),
    );
    let publish = |revision, endpoints| a.store.set_sharing_endpoint_manifest(revision, endpoints);
    let manifest = || async {
        let manifest = a.store.sharing_endpoint_manifest().await;
        manifest.expect("read").expect("manifest")
    };
    publish(0, vec![mine.clone(), left.clone(), shared.clone()])
        .await
        .expect("published");
    let passes = || {
        for since in a.sharing.departed_since.lock().expect("since").values_mut() {
            *since -= DEPARTED_GRACE_MS;
        }
    };

    joined(&a, &b);
    assert!(!every_member_records_its_address(&a).await);
    record_address(&a, Some(&mine.ts_fqdn)).await;
    record_address(&c, Some(&left.ts_fqdn)).await;
    // A server that publishes nothing says so, and one that is offline keeps
    // what it recorded.
    record_address(&b, None).await;
    assert!(every_member_records_its_address(&a).await);
    record_address(&b, Some(&shared.ts_fqdn)).await;
    record_address(&b, None).await;

    purge_departed_addresses(&a).await;
    assert_eq!(manifest().await.endpoints.len(), 3, "the grace period");
    // Back within it: it starts again.
    passes();
    joined(&a, &c);
    purge_departed_addresses(&a).await;
    a.sharing
        .network_fixture
        .lock()
        .expect("fixture")
        .members
        .pop();
    purge_departed_addresses(&a).await;
    assert_eq!(manifest().await.endpoints.len(), 3, "a new grace period");
    passes();
    purge_departed_addresses(&a).await;
    assert_eq!(manifest().await.endpoints, [mine.clone(), shared.clone()]);
    let records = a.store.settings_with_prefix("sharing.endpoint.node.").await;
    assert_eq!(records.expect("records").len(), 2);

    // Set up again under the same name: the member's address is not the old one's.
    record_address(&c, Some(&shared.ts_fqdn)).await;
    purge_departed_addresses(&a).await;
    passes();
    purge_departed_addresses(&a).await;
    assert_eq!(manifest().await.endpoints, [mine.clone(), shared.clone()]);

    // The list is never emptied; the record stays until its address can go.
    record_address(&c, Some(&left.ts_fqdn)).await;
    publish(manifest().await.revision, vec![left.clone()])
        .await
        .expect("published");
    purge_departed_addresses(&a).await;
    passes();
    purge_departed_addresses(&a).await;
    let last = manifest().await;
    assert_eq!(last.endpoints, std::slice::from_ref(&left));
    publish(last.revision, vec![left, mine.clone()])
        .await
        .expect("a member published");
    purge_departed_addresses(&a).await;
    assert_eq!(manifest().await.endpoints, [mine]);
}

/// The cluster shrank to one server. An empty roster alone shows nothing; that
/// Raft lists only this server shows that every other one left.
#[tokio::test]
async fn the_last_server_of_a_cluster_purges_all_the_others() {
    use crate::sharing_handoff::{
        every_member_records_its_address, prune_departed, purge_departed_addresses, record_address,
        DEPARTED_GRACE_MS,
    };
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    let c = cluster.node("node-c", true);
    let template = open_invitation(&a).await.endpoints.remove(0);
    let endpoint = |name: &str, last: u8| {
        let mut endpoint = template.clone();
        endpoint.ts_fqdn = format!("{name}.tail-a.ts.net");
        endpoint.ipv4 = format!("100.64.1.{last}").parse().expect("address");
        endpoint.spki_sha256 = format!("{last:x}").repeat(64);
        endpoint
    };
    let (mine, theirs, other) = (
        endpoint("lab1", 2),
        endpoint("lab2", 3),
        endpoint("lab3", 4),
    );
    a.store
        .set_sharing_endpoint_manifest(0, vec![mine.clone(), theirs.clone(), other.clone()])
        .await
        .expect("published");
    let published = || async {
        let manifest = a.store.sharing_endpoint_manifest().await;
        manifest.expect("read").expect("manifest").endpoints
    };
    for (state, address) in [(&a, &mine), (&b, &theirs), (&c, &other)] {
        record_address(state, Some(&address.ts_fqdn)).await;
    }
    authorize(&b, KEY_A).await.expect("holder");

    let passes = || async {
        pass(&a).await;
        prune_departed(&a).await;
        purge_departed_addresses(&a).await;
    };
    passes().await;
    assert!(a.sharing.departed_since.lock().expect("since").is_empty());
    assert!(!every_member_records_its_address(&a).await);

    a.sharing.network_fixture.lock().expect("fixture").alone = true;
    assert!(every_member_records_its_address(&a).await);
    passes().await;
    assert_eq!(published().await.len(), 3, "the grace period");
    assert_eq!(cluster.holder().await.as_deref(), Some("node-b"));
    grace_passes(&a);
    for since in a.sharing.departed_since.lock().expect("since").values_mut() {
        *since -= DEPARTED_GRACE_MS;
    }
    passes().await;
    assert_eq!(published().await, [mine]);
    // The key's server left too: this one can be given a key again.
    assert_eq!(cluster.holder().await, None);
}

#[tokio::test]
async fn an_invitation_with_a_record_is_never_issued_again() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    authorize(&a, KEY_A).await.expect("key");
    let invite = open_invitation(&a).await;
    let job = Job {
        invitation: invite.id,
        cleanup: false,
        ..record(Some("tail-a.ts.net"), None, vec![share("11", "500")])
    };
    store_job(&a, &job).await.expect("live record");
    cluster.calls();
    assert_eq!(
        issue_owned(&a, invite, false).await.err(),
        Some("sharing_network_outcome_unknown")
    );
    settle_down().await;
    assert_eq!(cluster.calls(), ["list"], "no second share is requested");
    assert_eq!(jobs(&a).await.expect("records"), [job]);
}

#[tokio::test]
async fn a_key_for_another_account_is_refused_while_shares_are_open() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    authorize(&a, KEY_A).await.expect("holder");
    let open = Job {
        invitation: open_invitation(&a).await.id,
        cleanup: false,
        ..record(Some("tail-a.ts.net"), None, vec![share("11", "500")])
    };
    store_job(&a, &open).await.expect("record");
    assert_eq!(
        authorize(&b, KEY_B).await,
        Err("sharing_network_account_mismatch")
    );
    assert_eq!(cluster.holder().await.as_deref(), Some("node-a"));
    assert!(!keyed(&b));
    // The device is gone, and with it the share: nothing is left to own.
    let gone = Job {
        shares: vec![share("99", "500")],
        ..open
    };
    store_job(&a, &gone).await.expect("record");
    authorize(&b, KEY_A).await.expect("same account");
    assert_eq!(cluster.holder().await.as_deref(), Some("node-b"));
}

#[tokio::test]
async fn failed_issue_reports_cancellation_failure_and_preserves_cleanup_intent() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    assert!(directory(&a)
        .expect("owned record directory")
        .starts_with(cluster.root.path()));
    let database =
        rusqlite::Connection::open(cluster.root.path().join("store.sqlite")).expect("database");
    database
        .execute_batch("DROP TABLE sharing_invitations;")
        .expect("inject cancellation storage failure");
    let invitation = Uuid::new_v4();
    assert!(jobs(&a)
        .await
        .expect("no record saved before failed issuance")
        .is_empty());
    observe_failed_issue_cleanup(&a, invitation).await;
    assert_eq!(last_error(&a), Some(AUTHORITY));
    let job = Job {
        invitation,
        completed: false,
        cleanup: false,
        ..record(None, None, vec![])
    };
    store_job(&a, &job).await.expect("record");
    observe_failed_issue_cleanup(&a, invitation).await;
    assert!(
        jobs(&a).await.expect("records")[0].cleanup,
        "cleanup is attempted despite the first cancellation failure"
    );
    assert_eq!(last_error(&a), Some(AUTHORITY));
}

#[tokio::test]
async fn abandoned_completed_record_keeps_durable_cleanup_intent() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    let job = Job {
        cleanup: false,
        ..record(Some("tail-a.ts.net"), None, vec![share("11", "456")])
    };
    store_job(&a, &job)
        .await
        .expect("completed before delivery");
    abandon(&a, job.invitation).await.expect("abandoned");
    assert_eq!(
        jobs(&a).await.expect("records"),
        [Job {
            cleanup: true,
            ..job
        }],
        "a still-open Cinema invitation cannot hide abandonment after restart"
    );
}

#[test]
fn a_logged_route_names_no_device_or_invite() {
    assert_eq!(route_template("tailnet/-/devices"), "tailnet/-/devices");
    assert_eq!(route_template("device-invites/123"), "device-invites/{id}");
    assert_eq!(
        route_template("device/nABC/device-invites"),
        "device/{id}/device-invites"
    );
}

/// Let the detached end of an issue finish.
async fn settle_down() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}
fn copy(invite: &Invitation) -> Invitation {
    Invitation {
        identity: invite.identity.clone(),
        name: invite.name.clone(),
        endpoints: invite.endpoints.clone(),
        id: invite.id,
        secret: Secret::from_cleartext(invite.secret.expose()),
        expires_at_ms: invite.expires_at_ms,
    }
}
async fn published(state: &AppState) -> Invitation {
    let invite = open_invitation(state).await;
    state
        .store
        .set_sharing_endpoint_manifest(0, invite.endpoints.clone())
        .await
        .expect("published endpoints");
    invite
}

#[tokio::test]
async fn a_member_cannot_reissue_and_thereby_end_a_live_share() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    authorize(&a, KEY_A).await.expect("holder");
    let invite = published(&a).await;
    issue_for_member(&a, copy(&invite)).await.expect("issued");
    let live = jobs(&a).await.expect("records");
    assert!(live[0].completed && !live[0].cleanup);
    cluster.calls();
    // Open with a record, then accepted, then accepted without a record.
    let refused = Some("sharing_invalid_request");
    assert_eq!(issue_for_member(&a, copy(&invite)).await.err(), refused);
    let now = clock_ms();
    let hash = |domain| plurx_core::sharing::secret_hash(domain, &invite.secret);
    let claimed = a
        .store
        .claim_share(plurx_core::sharing::ShareClaim {
            invitation_id: invite.id,
            invitation_hash: hash(plurx_core::sharing::SecretDomain::Invitation),
            claim_id: Uuid::new_v4(),
            grant_id: Uuid::new_v4(),
            recipient_server_id: Uuid::new_v4(),
            recipient_name: "Friend".into(),
            credential_hash: "b".repeat(64),
            now_ms: now,
        })
        .await
        .expect("claim");
    assert!(matches!(
        claimed,
        plurx_core::sharing::ClaimOutcome::Created(_)
    ));
    assert_eq!(issue_for_member(&a, copy(&invite)).await.err(), refused);
    settle_down().await;
    assert_eq!(jobs(&a).await.expect("records"), live);
    remove(&a, &live[0]).await.expect("record lost");
    assert_eq!(issue_for_member(&a, copy(&invite)).await.err(), refused);
    settle_down().await;
    assert!(a
        .store
        .sharing_network_retained(invite.id, clock_ms())
        .await
        .expect("grant"));
    assert!(cluster.calls().is_empty(), "Tailscale was not asked");
}

#[tokio::test]
async fn a_share_that_cannot_be_recorded_is_ended_with_the_key_at_hand() {
    for keep_shares in [false, true] {
        let cluster = Cluster::new().await;
        let a = cluster.node("node-a", true);
        authorize(&a, KEY_A).await.expect("holder");
        let invite = published(&a).await;
        cluster.api.lock().expect("api").keep_shares = keep_shares;
        cluster
            .database()
            .execute_batch(
                "CREATE TRIGGER refuse BEFORE INSERT ON settings
                 WHEN NEW.value LIKE '%\"id\":\"900\"%'
                 BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .expect("fail the write that follows the share");
        assert_eq!(
            issue_for_member(&a, invite).await.err(),
            Some(AUTHORITY),
            "keep_shares={keep_shares}"
        );
        settle_down().await;
        assert!(cluster.calls().contains(&"delete 900".to_owned()));
        let left = jobs(&a).await.expect("records");
        let api = cluster.api.lock().expect("api");
        if keep_shares {
            assert_eq!(left[0].attempting.as_deref(), Some("11"));
            assert!(left[0].cleanup && api.invites.contains_key("900"));
        } else {
            assert!(left.is_empty() && api.invites.is_empty());
        }
    }
}

#[tokio::test]
async fn the_issue_deadline_never_cuts_off_a_share_already_asked_for() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    authorize(&a, KEY_A).await.expect("holder");
    let invite = published(&a).await;
    let timeout = Duration::from_secs(1);
    a.sharing
        .network_fixture
        .lock()
        .expect("fixture")
        .issue_timeout = Some(timeout);
    cluster.api.lock().expect("api").share_delay = timeout + Duration::from_millis(500);
    issue_for_member(&a, invite).await.expect("issued");
    let job = jobs(&a).await.expect("records").remove(0);
    assert_eq!(job.shares, [share("11", "900")]);
    assert!(job.completed && job.attempting.is_none());
}

/// With many servers the shares can outlast the time an invitation has.
#[tokio::test]
async fn an_invitation_past_the_issue_deadline_keeps_the_shares_it_has() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let listing = vec![
        device("11", "cinema-one", "tail-a", "100.64.1.2"),
        device("12", "cinema-two", "tail-a", "100.64.1.3"),
    ];
    cluster
        .api
        .lock()
        .expect("api")
        .listings
        .insert(KEY_A, listing);
    authorize(&a, KEY_A).await.expect("holder");
    let mut invite = open_invitation(&a).await;
    let mut second = invite.endpoints[0].clone();
    for (endpoint, name, last) in [
        (&mut invite.endpoints[0], "cinema-one", 2),
        (&mut second, "cinema-two", 3),
    ] {
        endpoint.ts_fqdn = format!("{name}.tail-a.ts.net");
        endpoint.ipv4 = std::net::Ipv4Addr::new(100, 64, 1, last);
    }
    invite.endpoints.truncate(1);
    invite.endpoints.push(second);
    let timeout = Duration::from_secs(1);
    a.sharing
        .network_fixture
        .lock()
        .expect("fixture")
        .issue_timeout = Some(timeout);
    cluster.api.lock().expect("api").share_delay = timeout + Duration::from_millis(500);
    let combined = issue_owned(&a, invite, false).await.expect("issued");
    let combined = ConnectionInvitation::parse(&combined).expect("combined invitation");
    let named: Vec<_> = combined.network.iter().map(|s| &s.ts_fqdn).collect();
    assert_eq!(named, ["cinema-one.tail-a.ts.net"]);
    let inner = Invitation::parse(&combined.invitation).expect("invitation");
    assert_eq!(inner.endpoints.len(), 2);
    let job = jobs(&a).await.expect("records").remove(0);
    assert!(job.completed && job.attempting.is_none() && job.shares.len() == 1);
}

#[tokio::test]
async fn an_issue_fails_when_its_node_or_record_is_replaced_meanwhile() {
    let moved = "UPDATE settings SET value = 'node-b' WHERE key = 'sharing.network.holder';";
    let ended = "UPDATE settings SET value = json_set(value, '$.cleanup', json('true'))
         WHERE key LIKE 'sharing.network.job.%';";
    let removed = "DELETE FROM settings WHERE key LIKE 'sharing.network.job.%';";
    for change in [moved, ended, removed] {
        let cluster = Cluster::new().await;
        let a = cluster.node("node-a", true);
        let b = cluster.node("node-b", true);
        authorize(&a, KEY_A).await.expect("holder");
        legacy_key(&b, KEY_A).await;
        let invite = published(&a).await;
        let id = invite.id;
        let database = cluster.database();
        cluster.api.lock().expect("api").on_share = Some(Box::new(move || {
            database.execute_batch(change).expect("meanwhile");
        }));
        assert_eq!(
            issue_for_member(&a, invite).await.err(),
            Some(UNAVAILABLE),
            "{change}"
        );
        settle_down().await;
        for job in jobs(&a).await.expect("records") {
            assert!(job.cleanup && !job.completed, "{change}");
        }
        // Whoever holds the key now ends the share nobody received.
        pass(&b).await;
        assert!(jobs(&a).await.expect("records").is_empty(), "{change}");
        assert!(cluster.api.lock().expect("api").invites.is_empty());
        assert!(!a
            .store
            .sharing_network_retained(id, clock_ms())
            .await
            .expect("cancelled"));
    }
}

#[tokio::test]
async fn a_saved_record_never_loses_its_cleanup_mark() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let ended = record(None, None, vec![share("11", "500")]);
    store_job(&a, &ended).await.expect("record");
    let mut stale = Job {
        cleanup: false,
        ..ended.clone()
    };
    save(&a, &mut stale).await.expect("saved");
    assert!(stale.cleanup);
    assert_eq!(jobs(&a).await.expect("records"), [ended]);
}

#[tokio::test]
async fn another_account_can_be_linked_over_ended_records_and_discard_them() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    authorize(&a, KEY_A).await.expect("holder");
    // Never swept, so not known to be stranded by anyone.
    let marked = record(Some("tail-a.ts.net"), Some("11"), vec![share("11", "500")]);
    let unmarked = Job {
        cleanup: false,
        ..record(Some("tail-a.ts.net"), None, vec![share("11", "501")])
    };
    for job in [&marked, &unmarked] {
        store_job(&a, job).await.expect("record");
    }
    authorize(&b, KEY_B).await.expect("another account");
    pass(&b).await;
    let answer = status(&b).await.expect("status");
    assert_eq!(answer["stranded"].as_array().expect("stranded").len(), 2);
    assert_eq!(answer["stranded"][0]["reason"], "other_account");
    // The former holder is not even a member any more.
    for job in [&marked, &unmarked] {
        discard(&b, job.invitation).await.expect("discarded");
    }
    assert!(jobs(&b).await.expect("records").is_empty());
}

#[tokio::test]
async fn unfinishable_records_cost_one_listing_until_the_recheck() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    authorize(&a, KEY_A).await.expect("holder");
    let unknown = record(Some("tail-a.ts.net"), Some("11"), vec![]);
    let foreign = record(Some("tail-b.ts.net"), None, vec![share("22", "501")]);
    store_job(&a, &unknown).await.expect("record");
    store_job(&a, &foreign).await.expect("record");
    cluster.calls();
    for _ in 0..3 {
        pass(&a).await;
    }
    assert_eq!(cluster.calls(), ["list"]);
    assert_eq!(account_status(&a).await.stranded.len(), 2);
    // A record the last listing did not judge is looked at right away.
    let ended = record(Some("tail-a.ts.net"), None, vec![share("99", "502")]);
    store_job(&a, &ended).await.expect("record");
    pass(&a).await;
    assert_eq!(cluster.calls(), ["list"]);
    assert_eq!(jobs(&a).await.expect("records").len(), 2);
    a.sharing.network_swept.lock().expect("swept").at_ms = Some(clock_ms() - ACCOUNT_RECHECK_MS);
    pass(&a).await;
    assert_eq!(cluster.calls(), ["list"]);
}

#[tokio::test]
async fn unknown_and_unreadable_records_are_shown_and_can_be_discarded() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    // Its own name: discards are limited per member across the test process.
    let b = cluster.node("node-discard", true);
    joined(&b, &a);
    authorize(&a, KEY_A).await.expect("holder");
    let unknown = record(Some("tail-a.ts.net"), Some("11"), vec![]);
    let finishable = record(Some("tail-a.ts.net"), None, vec![share("99", "501")]);
    store_job(&a, &unknown).await.expect("record");
    store_job(&a, &finishable).await.expect("record");
    let broken = Uuid::new_v4();
    a.store
        .put_setting(&job_key(broken), "{\"invitation\":")
        .await
        .expect("undecodable record");
    pass(&a).await;
    assert_eq!(
        jobs(&a).await.expect("records"),
        std::slice::from_ref(&unknown),
        "an undecodable record holds up no other"
    );
    let answer = status(&b).await.expect("status");
    assert_eq!(answer["last_error"], Value::Null);
    assert_eq!(
        answer["stranded"],
        json!([
            {"invitation_id":unknown.invitation,"created_at_ms":7,"tailnet":"tail-a.ts.net",
             "reason":"unknown_outcome","devices":[{"id":"11","name":"cinema.tail-a.ts.net"}]},
            {"invitation_id":broken,"created_at_ms":null,"tailnet":null,
             "reason":"unreadable","devices":[]},
        ])
    );
    authorize(&a, KEY_A).await.expect("renewed key");
    discard_here(&a, unknown.invitation)
        .await
        .expect("discarded");
    discard(&b, broken).await.expect("discarded");
    let left = a.store.settings_with_prefix(JOB_PREFIX).await;
    assert!(left.expect("records").is_empty());
}

#[tokio::test]
async fn a_silent_holder_is_not_a_missing_key_and_a_failure_refreshes_the_status() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-codes", true);
    let id = Uuid::new_v4();
    let invite = open_invitation(&b).await;
    assert_eq!(discard(&b, id).await, Err(UNAUTHORIZED));
    assert_eq!(issue(&b, copy(&invite)).await.err(), Some(UNAUTHORIZED));

    authorize(&a, KEY_A).await.expect("holder");
    assert_eq!(discard(&b, id).await, Err(HOLDER_UNREACHABLE));
    assert_eq!(
        issue(&b, copy(&invite)).await.err(),
        Some(HOLDER_UNREACHABLE)
    );
    let answer = status(&b).await.expect("status");
    assert_eq!(answer["configured"], true);
    assert_eq!(answer["observation_error"], HOLDER_UNREACHABLE);
    // Its own node still falls back to a sign-in link.
    assert_eq!(
        crate::sharing_handoff::join_key(&b).await.err(),
        Some(UNAUTHORIZED)
    );

    joined(&b, &a);
    crate::sharing_handoff::forget_status(&b).await;
    status(&b).await.expect("status");
    assert!(b.sharing.network_holder_status.lock().await.is_some());
    // Nothing is published, so the holder refuses.
    assert_eq!(
        issue(&b, copy(&invite)).await.err(),
        Some("sharing_invalid_request")
    );
    assert!(b.sharing.network_holder_status.lock().await.is_none());
}

/// A grant whose recipient reaches this server's old device `11`, while the
/// server now publishes device `12` beside it.
async fn switched(a: &AppState, cluster: &Cluster) -> Uuid {
    cluster.api.lock().expect("api").listings.insert(
        KEY_A,
        vec![
            device("11", "cinema", "tail-a", "100.64.1.2"),
            device("12", "cinema-own", "tail-a", "100.64.1.3"),
        ],
    );
    authorize(a, KEY_A).await.expect("key");
    let invite = open_invitation(a).await;
    let mut own = invite.endpoints[0].clone();
    own.ts_fqdn = "cinema-own.tail-a.ts.net".into();
    own.ipv4 = "100.64.1.3".parse().expect("address");
    a.store
        .set_sharing_endpoint_manifest(0, vec![invite.endpoints[0].clone(), own])
        .await
        .expect("both addresses");
    a.store
        .put_setting("sharing.endpoint.retiring.node-a", "cinema.tail-a.ts.net")
        .await
        .expect("retiring");
    let live = Job {
        invitation: invite.id,
        cleanup: false,
        ..record(Some("tail-a.ts.net"), None, vec![share("11", "500")])
    };
    store_job(a, &live).await.expect("live record");
    let mut api = cluster.api.lock().expect("api");
    api.invites.insert("500".into(), "11".into());
    api.calls.clear();
    invite.id
}

#[tokio::test]
async fn a_recipient_is_sent_a_link_for_the_new_device_only_and_a_lost_link_is_replaced() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    let invitation = switched(&a, &cluster).await;
    let first = reshare(&a, invitation).await.expect("links");
    assert_eq!(first.shares.len(), 1);
    assert_eq!(first.shares[0].ts_fqdn, "cinema-own.tail-a.ts.net");
    assert!(first.accepted.is_empty());
    assert_eq!(cluster.calls(), ["list", "share 12"]);
    let job = jobs(&a).await.expect("records").remove(0);
    // The old device keeps its share until it is retired.
    assert_eq!(job.shares.len(), 2);
    assert_eq!(job.shares[0], share("11", "500"));
    assert!(job.attempting.is_none() && !job.cleanup);

    // Asked again before the recipient accepted: one fresh link, not two.
    let replaced = job.shares[1].id.clone();
    let again = reshare(&a, invitation).await.expect("fresh link");
    assert_eq!(again.shares.len(), 1);
    assert_eq!(
        cluster.calls(),
        [
            "list".to_owned(),
            format!("get {replaced}"),
            format!("delete {replaced}"),
            "share 12".to_owned()
        ]
    );
    assert_eq!(jobs(&a).await.expect("records")[0].shares.len(), 2);
}

/// With many servers the links can outlast the time a request has: asked again,
/// the servers still missing come first.
#[tokio::test]
async fn device_links_go_on_where_time_ran_out() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let names = ["cinema-one", "cinema-two"];
    let listing = (names
        .iter()
        .zip(["11", "12"])
        .zip(["100.64.1.2", "100.64.1.3"]))
    .map(|((name, id), ip)| device(id, name, "tail-a", ip))
    .collect();
    cluster
        .api
        .lock()
        .expect("api")
        .listings
        .insert(KEY_A, listing);
    authorize(&a, KEY_A).await.expect("key");
    let invite = open_invitation(&a).await;
    let endpoints = (names.iter().zip([2, 3]))
        .map(|(name, last)| {
            let mut endpoint = invite.endpoints[0].clone();
            endpoint.ts_fqdn = format!("{name}.tail-a.ts.net");
            endpoint.ipv4 = std::net::Ipv4Addr::new(100, 64, 1, last);
            endpoint
        })
        .collect();
    a.store
        .set_sharing_endpoint_manifest(0, endpoints)
        .await
        .expect("published");
    let timeout = Duration::from_secs(1);
    a.sharing
        .network_fixture
        .lock()
        .expect("fixture")
        .issue_timeout = Some(timeout);
    cluster.api.lock().expect("api").share_delay = timeout + Duration::from_millis(500);
    for name in names {
        let links = reshare(&a, invite.id).await.expect("links");
        assert!(links.more);
        let named: Vec<_> = links.shares.iter().map(|s| s.ts_fqdn.as_str()).collect();
        assert_eq!(named, [format!("{name}.tail-a.ts.net")]);
    }
}

/// An importing cluster in the middle of an update saves what every member can
/// dial with.
#[tokio::test]
async fn a_long_list_is_saved_only_once_every_member_reads_it() {
    use crate::sharing_handoff::{record_address, storable_endpoints};
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", true);
    let b = cluster.node("node-b", true);
    let long = vec![open_invitation(&a).await.endpoints.remove(0); 6];
    assert_eq!(storable_endpoints(&a, long.clone()).await.len(), 4);
    joined(&a, &b);
    assert_eq!(storable_endpoints(&a, long.clone()).await.len(), 4);
    record_address(&b, None).await;
    assert_eq!(storable_endpoints(&a, long).await.len(), 6);
}

#[tokio::test]
async fn an_ended_share_gets_no_device_link_and_an_unknown_outcome_no_second_one() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    let invitation = switched(&a, &cluster).await;
    assert_eq!(
        reshare(&a, Uuid::new_v4()).await.err(),
        Some("sharing_not_found")
    );
    let mut job = jobs(&a).await.expect("records").remove(0);
    job.attempting = Some("12".into());
    store_job(&a, &job).await.expect("unknown outcome");
    cluster.calls();
    assert_eq!(
        reshare(&a, invitation).await.err(),
        Some("sharing_network_outcome_unknown")
    );
    assert_eq!(cluster.calls(), ["list"]);
}

#[tokio::test]
async fn retiring_a_device_ends_its_shares_and_keeps_the_grant_and_the_new_share() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    let invitation = switched(&a, &cluster).await;
    reshare(&a, invitation).await.expect("links");
    let manifest = a
        .store
        .sharing_endpoint_manifest()
        .await
        .expect("manifest")
        .expect("published");
    a.store
        .set_sharing_endpoint_manifest(manifest.revision, vec![manifest.endpoints[1].clone()])
        .await
        .expect("unpublished");
    retire_device(&a, "cinema.tail-a.ts.net")
        .await
        .expect("retired");
    cluster.calls();
    cleanup(&a).await.expect("pass");
    let calls = cluster.calls();
    assert!(calls.contains(&"delete 500".to_owned()), "{calls:?}");
    let job = jobs(&a).await.expect("records").remove(0);
    assert_eq!(job.shares.len(), 1);
    assert_eq!(job.shares[0].device, "12");
    assert!(!job.cleanup && job.completed);
    assert!(a
        .store
        .sharing_network_retained(invitation, clock_ms())
        .await
        .expect("grant"));
    // Done once: the next pass asks Tailscale for nothing.
    cleanup(&a).await.expect("idle pass");
    assert!(cluster.calls().is_empty());
}

#[tokio::test]
async fn a_device_in_use_again_keeps_its_shares_despite_an_old_retirement() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    switched(&a, &cluster).await;
    // Retired while nothing could process it, then published again.
    retire_device(&a, "cinema.tail-a.ts.net")
        .await
        .expect("retired");
    cleanup(&a).await.expect("pass");
    assert!(!cluster
        .calls()
        .iter()
        .any(|call| call.starts_with("delete")));
    assert_eq!(
        jobs(&a).await.expect("records")[0].shares,
        [share("11", "500")]
    );
    assert!(a
        .store
        .settings_with_prefix(RETIRED_PREFIX)
        .await
        .expect("settings")
        .is_empty());
}

#[tokio::test]
async fn a_retirement_without_a_key_is_no_failure() {
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    retire_device(&a, "cinema.tail-a.ts.net")
        .await
        .expect("retired");
    assert!(cleanup(&a).await.is_ok());
    unretire_device(&a).await.expect("back in use");
    assert!(a
        .store
        .settings_with_prefix(RETIRED_PREFIX)
        .await
        .expect("settings")
        .is_empty());
}

/// Both Tailscales installed.
const BOTH: crate::sharing_host::Programs = crate::sharing_host::Programs {
    own_node: true,
    host: true,
};
async fn choose(
    state: &AppState,
    own_node: bool,
    programs: crate::sharing_host::Programs,
) -> Result<()> {
    crate::sharing_host::apply_route(state, own_node, programs, &mut None).await
}
fn saved_route(state: &AppState) -> crate::sharing_route::Saved {
    let install = crate::sharing_route::Install {
        container: false,
        bundled: true,
        configured: false,
    };
    crate::sharing_route::resolve(state.sharing.data_directory(), install).expect("saved route")
}

#[tokio::test]
async fn a_switch_to_the_own_node_is_saved_and_the_host_carries_until_it_joins() {
    use crate::sharing_route::{Route, Saved};
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    a.sharing.set_route(Saved::HOST);
    let none = crate::sharing_host::Programs {
        own_node: false,
        host: true,
    };
    assert_eq!(
        choose(&a, true, none).await,
        Err("sharing_own_node_unavailable")
    );
    assert_eq!(a.sharing.route(), (Route::Host, Saved::HOST));
    choose(&a, true, BOTH).await.expect("switch");
    let (route, saved) = a.sharing.route();
    assert_eq!((route, saved), (Route::OwnNode, Saved::SWITCHED));
    assert!(saved.joining && saved.from_host);
    // A restart in the middle of the switch finds the same choice.
    assert_eq!(saved_route(&a), Saved::SWITCHED);
    // Choosing what is already chosen changes nothing.
    choose(&a, true, BOTH).await.expect("again");
    assert_eq!(a.sharing.route().1, Saved::SWITCHED);
}

#[tokio::test]
async fn a_switch_to_a_host_without_tailscale_is_refused_and_nothing_changes() {
    use crate::sharing_route::{Route, Saved};
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    crate::sharing_route::save(a.sharing.data_directory(), Saved::OWN).expect("own");
    a.sharing.set_route(Saved::OWN);
    let no_host = crate::sharing_host::Programs {
        own_node: true,
        host: false,
    };
    assert_eq!(
        choose(&a, false, no_host).await,
        Err("sharing_route_host_unavailable")
    );
    assert_eq!(a.sharing.route(), (Route::OwnNode, Saved::OWN));
    assert_eq!(saved_route(&a), Saved::OWN);
}

#[tokio::test]
async fn a_return_to_the_host_keeps_the_old_address_and_a_lost_choice_stays_on_the_host() {
    use crate::sharing_route::{Route, Saved};
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    let invitation = switched(&a, &cluster).await;
    let data = a.sharing.data_directory().to_path_buf();
    std::fs::create_dir_all(data.join("sharing-node/state")).expect("node state");
    std::fs::create_dir_all(data.join("sharing-host")).expect("host directory");
    a.sharing.set_route(Saved::SWITCHED.joined());
    choose(&a, false, BOTH).await.expect("back to the host");
    assert_eq!(a.sharing.route(), (Route::Host, Saved::HOST));
    // The host's address, which every recipient accepted, is the one left.
    let left = a
        .store
        .sharing_endpoint_manifest()
        .await
        .expect("manifest")
        .expect("published")
        .endpoints;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].ts_fqdn, "cinema.tail-a.ts.net");
    assert_eq!(
        a.store
            .get_setting("sharing.endpoint.retiring.node-a")
            .await
            .expect("setting"),
        None
    );
    // The share of the old device is untouched.
    assert_eq!(jobs(&a).await.expect("records")[0].invitation, invitation);
    assert!(cluster
        .calls()
        .iter()
        .all(|call| !call.starts_with("DELETE")));
    // The node's state is kept for the owner to remove. If the saved choice
    // is then lost, that state must not move sharing back to the node.
    std::fs::remove_file(data.join("sharing-route.json")).expect("lose the choice");
    assert_eq!(saved_route(&a), Saved::HOST);
    // Choosing the node again clears the mark.
    a.sharing.set_route(Saved::HOST);
    choose(&a, true, BOTH).await.expect("own node again");
    assert!(!data.join("sharing-node/unused").exists());
}

#[tokio::test]
async fn an_unreadable_choice_is_replaced_without_moving_sharing_to_an_unused_host() {
    use crate::sharing_route::{Route, Saved};
    let cluster = Cluster::new().await;
    // Never used the host: the own node carries from the start.
    let a = cluster.node("node-a", false);
    a.sharing.route_unresolved();
    choose(&a, true, BOTH).await.expect("own node");
    assert_eq!(a.sharing.route(), (Route::OwnNode, Saved::OWN));
    // Used the node before the choice was lost: the host carries nothing.
    let b = cluster.node("node-b", false);
    let data = b.sharing.data_directory().to_path_buf();
    std::fs::create_dir_all(data.join("sharing-node/state")).expect("node state");
    std::fs::create_dir_all(data.join("sharing-host")).expect("host directory");
    b.sharing.route_unresolved();
    choose(&b, true, BOTH).await.expect("own node");
    assert_eq!(b.sharing.route().1, Saved::SWITCHED.joined());
    // Used the host and has no node yet: the host carries until it joins.
    let c = cluster.node("node-c", false);
    std::fs::create_dir_all(c.sharing.data_directory().join("sharing-host")).expect("host");
    c.sharing.route_unresolved();
    choose(&c, true, BOTH).await.expect("own node");
    assert_eq!(c.sharing.route().1, Saved::SWITCHED);
}

#[tokio::test]
async fn retiring_needs_an_old_address_and_a_node_that_carries_sharing() {
    use crate::sharing_route::Saved;
    let cluster = Cluster::new().await;
    let a = cluster.node("node-a", false);
    a.sharing.set_route(Saved::OWN);
    assert_eq!(
        crate::sharing_host::retire_host_address(&a).await,
        Err("sharing_route_nothing_to_retire")
    );
    switched(&a, &cluster).await;
    // Still joining: the host's address is the one that works.
    a.sharing.set_route(Saved::SWITCHED);
    assert_eq!(
        crate::sharing_host::retire_host_address(&a).await,
        Err("sharing_route_not_ready")
    );
    assert_eq!(cluster.calls(), Vec::<String>::new());
}
