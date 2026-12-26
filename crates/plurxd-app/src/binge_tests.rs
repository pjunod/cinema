//! The binge_status client, cache and poller against a Curator webhook fake.

use super::*;
use crate::watched::{DrainAuthority, WatchedLeasePolicy, WatchedNotifier};
use axum::http::StatusCode;
use axum::routing::post as post_route;
use plurx_core::cluster::coordination::{
    ClusterJobAuthority, StoreCoordinator, UnclusteredJobAuthority,
};
use plurx_core::domain::{ItemKind, LibraryKind, MetadataPatch, NewItem, NewLibrary};
use plurx_core::store::binge::{
    BingeEpisode, BingeJoinOutcome, BingeMemberState, BingePlanEvent, BingeStartOutcome,
    BingeStartRequest, NewBingeInvitation, WiredHolderRef, BINGE_CAPABILITY, START_INTENT_TTL_SECS,
};
use plurx_core::store::{OutboxEntry, SqliteStore};
use serde_json::{json, Value};

type Script = Arc<dyn Fn(&Value) -> (StatusCode, String) + Send + Sync>;
type Received = Arc<Mutex<Vec<Value>>>;

const FROM: BingeEpisode = BingeEpisode {
    season: 1,
    episode: 1,
};

/// A Curator webhook that records every body and answers it by `script`.
/// With `hang_status`, a `binge_status` call is recorded and never answered.
async fn curator_fake(script: Script, received: Received, hang_status: bool) -> String {
    let app = axum::Router::new().route(
        "/api/v1/webhooks/plurx",
        post_route(move |sent: String| {
            let script = Arc::clone(&script);
            let received = Arc::clone(&received);
            async move {
                let body: Value = serde_json::from_str(&sent).unwrap_or(Value::Null);
                received
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(body.clone());
                if hang_status && body["event"] == "binge_status" {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
                script(&body)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind webhook fake");
    let addr = listener.local_addr().expect("webhook address");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn script(f: impl Fn(&Value) -> (StatusCode, String) + Send + Sync + 'static) -> Script {
    Arc::new(f)
}

fn ok(body: Value) -> (StatusCode, String) {
    (StatusCode::OK, body.to_string())
}

fn sent(received: &Received) -> Vec<Value> {
    received
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

async fn pair(store: &dyn Store, base: &str) {
    store
        .put_setting(keys::MONARR_URL, base)
        .await
        .expect("url");
    store
        .put_setting(keys::MONARR_API_KEY, "secret")
        .await
        .expect("key");
}

/// A show with TMDB 95396 and one episode: `(show, episode)`.
async fn planned_show(store: &dyn Store) -> (i64, i64) {
    let library = store
        .create_library(&NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = |kind, parent_id, season, episode| NewItem {
        library_id: library.id,
        kind,
        parent_id,
        title: "Planned".into(),
        year: None,
        season_number: season,
        episode_number: episode,
    };
    let show = store
        .insert_item(&item(ItemKind::Show, None, None, None))
        .await
        .expect("show");
    store
        .apply_metadata(
            show,
            &MetadataPatch {
                tmdb_id: Some(95_396),
                ..Default::default()
            },
        )
        .await
        .expect("show ids");
    let season = store
        .insert_item(&item(ItemKind::Season, Some(show), Some(1), None))
        .await
        .expect("season");
    let episode = store
        .insert_item(&item(ItemKind::Episode, Some(season), Some(1), Some(1)))
        .await
        .expect("episode");
    (show, episode)
}

fn mirror(plan_id: i64, tmdb: Option<i64>, imdb: Option<&str>) -> BingePlanShow {
    BingePlanShow {
        plan_id,
        tmdb,
        imdb: imdb.map(str::to_owned),
        requested_by: None,
    }
}

fn show_ids() -> ShowIds {
    ShowIds {
        tmdb: Some(95_396),
        imdb: None,
    }
}

async fn user(store: &dyn Store, name: &str, admin: bool) -> i64 {
    store.create_user(name, "hash", admin).await.expect(name).id
}

async fn wire(store: &dyn Store, user: i64) -> String {
    wire_ids(store, &[user])
        .await
        .expect("wire id")
        .remove(&user)
        .expect("allocated")
}

fn memory_store() -> Arc<dyn Store> {
    Arc::new(SqliteStore::open_in_memory().expect("store"))
}

/// `200 {"matched": false}` is a Curator without binge plans: the poll and
/// the client say unsupported, and the mirror keeps what it had. An error
/// changes nothing either.
#[tokio::test]
async fn an_unsupported_or_failing_curator_changes_nothing() {
    let store = memory_store();
    planned_show(store.as_ref()).await;
    store
        .replace_plan_shows(&[mirror(41, Some(95_396), None)], 10)
        .await
        .expect("plan");
    let failing = Arc::new(AtomicBool::new(false));
    let fail = Arc::clone(&failing);
    let received = Received::default();
    let base = curator_fake(
        script(move |_| {
            if fail.load(Ordering::Relaxed) {
                (StatusCode::INTERNAL_SERVER_ERROR, String::new())
            } else {
                ok(json!({"matched": false}))
            }
        }),
        Arc::clone(&received),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;

    assert_eq!(
        poll_once(store.as_ref()).await.expect("poll"),
        PollOutcome::Unsupported
    );
    let client = BingeClient::new(Arc::clone(&store));
    assert_eq!(
        client.status(None, Some(&show_ids())).await.expect("read"),
        BingeStatus::Unsupported
    );
    failing.store(true, Ordering::Relaxed);
    assert!(
        poll_once(store.as_ref()).await.is_err(),
        "a 5xx is an error"
    );
    assert_eq!(
        store.binge_plan_shows().await.expect("mirror"),
        vec![mirror(41, Some(95_396), None)],
        "no expiry and no clearing on matched:false or an error"
    );
}

/// One `plan_shows` entry that does not parse makes the whole answer
/// unsupported: the plan it would have named is not read as ended.
#[tokio::test]
async fn a_malformed_plan_show_entry_changes_nothing() {
    let store = memory_store();
    planned_show(store.as_ref()).await;
    store
        .replace_plan_shows(&[mirror(41, Some(95_396), None)], 10)
        .await
        .expect("plan");
    let received = Received::default();
    let base = curator_fake(
        script(|_| {
            ok(json!({"plans": [], "plan_shows": [
                {"plan_id": 41, "tmdb": "95396"},
                {"plan_id": 42, "imdb": "tt0903747"},
            ]}))
        }),
        Arc::clone(&received),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;
    assert_eq!(
        poll_once(store.as_ref()).await.expect("poll"),
        PollOutcome::Unsupported
    );
    assert_eq!(
        store.binge_plan_shows().await.expect("mirror"),
        vec![mirror(41, Some(95_396), None)],
        "plan 41 is kept and plan 42 is not added"
    );
}

/// A supported plans answer fills the mirror (and the holder refs); a plan
/// it stops naming leaves only on a clean read, never on an error. The
/// plans read is anonymous and carries the issuer.
#[tokio::test]
async fn plan_shows_fill_the_mirror_and_a_plan_leaves_only_on_a_clean_read() {
    let store = memory_store();
    planned_show(store.as_ref()).await;
    let viewer = user(store.as_ref(), "viewer", false).await;
    let answer = Arc::new(Mutex::new((
        StatusCode::OK,
        json!({"plans": [], "plan_shows": [
            {"plan_id": 41, "tmdb": 95_396},
            {"plan_id": 42, "imdb": "tt0903747", "requested_by": {"user_id": "x"}},
        ]})
        .to_string(),
    )));
    let plans = Arc::clone(&answer);
    let received = Received::default();
    let base = curator_fake(
        script(move |body| {
            if body.get("kind").is_some() {
                ok(json!({"matched": true, "state": "none"}))
            } else {
                plans
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            }
        }),
        Arc::clone(&received),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;

    assert_eq!(
        poll_once(store.as_ref()).await.expect("poll"),
        PollOutcome::Polled { plans: 2 }
    );
    assert_eq!(
        store.binge_plan_shows().await.expect("mirror"),
        vec![
            mirror(41, Some(95_396), None),
            mirror(42, None, Some("tt0903747"))
        ],
        "a plan_shows entry's own requester field is ignored"
    );
    assert!(store
        .binge_holder_ref(41, viewer)
        .await
        .expect("ref")
        .is_some());
    let issuer = store.instance_id().await.expect("issuer");
    let plans_read = sent(&received)
        .into_iter()
        .find(|body| body.get("kind").is_none())
        .expect("plans read");
    assert_eq!(
        plans_read,
        json!({"event": "binge_status", "issuer": issuer})
    );

    *answer.lock().expect("answer") = (StatusCode::BAD_GATEWAY, String::new());
    assert!(poll_once(store.as_ref()).await.is_err());
    assert_eq!(store.binge_plan_shows().await.expect("mirror").len(), 2);

    *answer.lock().expect("answer") = (
        StatusCode::OK,
        json!({"plans": [], "plan_shows": [{"plan_id": 41, "tmdb": 95_396}]}).to_string(),
    );
    assert_eq!(
        poll_once(store.as_ref()).await.expect("poll"),
        PollOutcome::Polled { plans: 1 }
    );
    assert_eq!(
        store.binge_plan_shows().await.expect("mirror"),
        vec![mirror(41, Some(95_396), None)]
    );
}

/// The per-show read names the plan's requester; recording it binds the
/// requester's unbound invitation to the plan.
#[tokio::test]
async fn a_requester_from_the_per_show_read_binds_an_invitation() {
    let store = memory_store();
    let (show, _) = planned_show(store.as_ref()).await;
    let inviter = user(store.as_ref(), "sam", false).await;
    let invitee = user(store.as_ref(), "mia", false).await;
    let inviter_wire = wire(store.as_ref(), inviter).await;
    assert!(store
        .binge_invitation_create(&NewBingeInvitation {
            id: "inv_1",
            show_item: show,
            inviter,
            invitee,
            plan_id: None,
            created_at: now() - 60,
        })
        .await
        .expect("invite"));
    let requester = inviter_wire.clone();
    let received = Received::default();
    let base = curator_fake(
        script(move |body| {
            if body.get("kind").is_some() {
                ok(json!({"matched": true, "plan_id": 41, "state": "active",
                          "requested_by": {"user_id": requester, "user": "sam"}}))
            } else {
                ok(json!({"plans": [], "plan_shows": [{"plan_id": 41, "tmdb": 95_396}]}))
            }
        }),
        Arc::clone(&received),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;

    poll_once(store.as_ref()).await.expect("poll");
    assert_eq!(
        store.binge_plan_shows().await.expect("mirror")[0]
            .requested_by
            .as_deref(),
        Some(inviter_wire.as_str())
    );
    let invitations = store
        .binge_invitation_list_for(invitee)
        .await
        .expect("invitations");
    assert_eq!(invitations.len(), 1);
    assert_eq!(invitations[0].plan_id, Some(41), "bound to the plan");
    assert!(
        sent(&received)
            .iter()
            .all(|body| body.get("user_id").is_none()),
        "the requester read is anonymous"
    );
}

/// A requested member whose join Curator has is read under their own id,
/// and activated when the answer shows them active. One whose join is still
/// queued is not read by id at all.
#[tokio::test]
async fn a_requested_member_shown_active_is_activated() {
    let store = memory_store();
    let (show, _) = planned_show(store.as_ref()).await;
    let joined = user(store.as_ref(), "mia", false).await;
    let queued = user(store.as_ref(), "bo", false).await;
    let joined_wire = wire(store.as_ref(), joined).await;
    let queued_wire = wire(store.as_ref(), queued).await;
    store
        .replace_plan_shows(&[mirror(41, Some(95_396), None)], 10)
        .await
        .expect("plan");
    let join = BingePlanEvent::Join {
        plan_id: 41,
        from: FROM,
        invitation: None,
    };
    for member in [joined, queued] {
        assert!(store
            .binge_member_request(41, member, FROM, 20)
            .await
            .expect("asked"));
    }
    assert!(store
        .enqueue_plan_event(joined, show, &join, 21)
        .await
        .expect("join"));
    for entry in store.due_watched(10).await.expect("claim") {
        store
            .settle_watched(&OutboxEntry {
                attempts: 1,
                status: "ok".into(),
                next_at: 0,
                ..entry
            })
            .await
            .expect("delivered");
    }
    assert!(store
        .enqueue_plan_event(queued, show, &join, 22)
        .await
        .expect("join"));
    let received = Received::default();
    let base = curator_fake(
        script(
            move |body| match body.get("user_id").and_then(Value::as_str) {
                Some(id) => ok(json!({"matched": true, "plan_id": 41, "state": "active",
                                  "members": [{"user_id": id, "state": "active"}]})),
                None if body.get("kind").is_some() => {
                    ok(json!({"matched": true, "plan_id": 41, "state": "active"}))
                }
                None => ok(json!({"plans": [], "plan_shows": [{"plan_id": 41, "tmdb": 95_396}]})),
            },
        ),
        Arc::clone(&received),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;

    poll_once(store.as_ref()).await.expect("poll");
    let states = store
        .binge_members(41)
        .await
        .expect("members")
        .into_iter()
        .map(|member| (member.user_id, member.state))
        .collect::<HashMap<_, _>>();
    assert_eq!(states[&joined], BingeMemberState::Active);
    assert_eq!(states[&queued], BingeMemberState::Requested);
    let named = sent(&received)
        .iter()
        .filter_map(|body| {
            body.get("user_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect::<Vec<_>>();
    assert_eq!(named, vec![joined_wire]);
    assert!(!named.contains(&queued_wire));
}

/// Only an admin or an active member of the show's plan is named on a read;
/// anyone else, and no one, read anonymously. Answers are reused for 30 s.
#[tokio::test]
async fn reads_name_only_admins_and_active_members_and_are_cached() {
    let store = memory_store();
    planned_show(store.as_ref()).await;
    let member = user(store.as_ref(), "mia", false).await;
    let requested = user(store.as_ref(), "bo", false).await;
    let stranger = user(store.as_ref(), "guest", false).await;
    let admin = user(store.as_ref(), "paul", true).await;
    store
        .replace_plan_shows(&[mirror(41, Some(95_396), None)], 10)
        .await
        .expect("plan");
    store
        .binge_member_activate(41, member, FROM, 20)
        .await
        .expect("active");
    store
        .binge_member_request(41, requested, FROM, 20)
        .await
        .expect("requested");
    let received = Received::default();
    let base = curator_fake(
        script(|_| ok(json!({"matched": true, "plan_id": 41, "state": "active"}))),
        Arc::clone(&received),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;
    let client = BingeClient::new(Arc::clone(&store));
    let show = show_ids();
    for asker in [
        None,
        Some(stranger),
        Some(requested),
        Some(member),
        Some(admin),
    ] {
        assert!(matches!(
            client.status(asker, Some(&show)).await.expect("read"),
            BingeStatus::Answer(_)
        ));
    }
    let named = sent(&received)
        .iter()
        .map(|body| {
            body.get("user_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        named,
        vec![
            None,
            Some(wire(store.as_ref(), member).await),
            Some(wire(store.as_ref(), admin).await)
        ],
        "the stranger and the pending member reuse the anonymous answer"
    );
    let calls = sent(&received).len();
    client
        .status(Some(member), Some(&show))
        .await
        .expect("read");
    assert_eq!(sent(&received).len(), calls, "within the 30 s floor");
}

/// Holder refs are the HMAC of the replicated key over plan, wire id and
/// epoch: the same from every computation (every node reads the same key,
/// seeded once), different across plans, and rotated at once, in the same
/// write as the setting, when "Send watch state to Curator" changes.
#[tokio::test]
async fn holder_refs_are_stable_and_rotate_with_the_watch_sync_setting() {
    let store = memory_store();
    let viewer = user(store.as_ref(), "viewer", false).await;
    store
        .replace_plan_shows(
            &[
                mirror(41, Some(95_396), None),
                mirror(42, Some(1_399), None),
            ],
            10,
        )
        .await
        .expect("plans");
    assert_eq!(refresh_holder_refs(store.as_ref()).await.expect("refs"), 2);
    let key_hex = store
        .get_setting(keys::BINGE_HOLDER_KEY)
        .await
        .expect("key")
        .expect("seeded");
    assert_eq!(
        store
            .get_or_init_setting(keys::BINGE_HOLDER_KEY, &"0".repeat(64))
            .await
            .expect("another node's seed"),
        key_hex,
        "a second node's seed loses to the first"
    );
    let key = hex::decode(&key_hex).expect("hex key");
    assert_eq!(key.len(), 32);
    let viewer_wire = wire(store.as_ref(), viewer).await;
    let stored = |plan| {
        let store = Arc::clone(&store);
        async move {
            store
                .binge_holder_ref(plan, viewer)
                .await
                .expect("ref")
                .expect("present")
        }
    };
    let first = stored(41).await;
    assert_eq!(Some(first.clone()), holder_ref(&key, 41, &viewer_wire, 0));
    assert_ne!(first, stored(42).await, "differs across plans");
    assert_eq!(
        refresh_holder_refs(store.as_ref()).await.expect("again"),
        0,
        "nothing missing, nothing written"
    );
    assert_eq!(stored(41).await, first, "stable per person, plan and epoch");

    // A set computed before another node created a user is merged without
    // removing that user's ref.
    let before = store.binge_holder_refs().await.expect("refs");
    let late = user(store.as_ref(), "late", false).await;
    assert_eq!(
        refresh_holder_refs(store.as_ref()).await.expect("late"),
        2,
        "only the new user's refs are written"
    );
    let before = before
        .into_iter()
        .map(|holder| WiredHolderRef {
            holder,
            wire_id: viewer_wire.clone(),
        })
        .collect::<Vec<_>>();
    assert!(store
        .merge_holder_refs(&before, 0)
        .await
        .expect("stale set"));
    assert!(
        store
            .binge_holder_ref(41, late)
            .await
            .expect("ref")
            .is_some(),
        "an older set does not remove a newer user's ref"
    );

    put_watch_sync(store.as_ref(), true).await.expect("on");
    let rotated = stored(41).await;
    assert_ne!(rotated, first, "a new epoch, a new ref");
    assert_eq!(Some(rotated.clone()), holder_ref(&key, 41, &viewer_wire, 1));
    put_watch_sync(store.as_ref(), true)
        .await
        .expect("on again");
    assert_eq!(stored(41).await, rotated, "no change, no rotation");
}

fn notifier_authority(store: &Arc<dyn Store>) -> DrainAuthority {
    let authority: Arc<dyn ClusterJobAuthority> = Arc::new(UnclusteredJobAuthority);
    DrainAuthority {
        coordinator: StoreCoordinator::new(Arc::clone(store), "node-a").expect("coordinator"),
        authority,
        policy: WatchedLeasePolicy {
            ttl: Duration::from_millis(900),
            heartbeat: Duration::from_millis(300),
            retry: Duration::from_millis(100),
        },
    }
}

/// A poll Curator never answers runs out its own timeout as a task of its
/// own, while the drain keeps delivering.
#[tokio::test]
async fn a_hung_poll_does_not_stall_the_drain() {
    let store = memory_store();
    store
        .put_setting(keys::MONARR_WATCHED_SYNC, "1")
        .await
        .expect("consent");
    let received = Received::default();
    let base = curator_fake(
        script(|_| (StatusCode::NO_CONTENT, String::new())),
        Arc::clone(&received),
        true,
    )
    .await;
    pair(store.as_ref(), &base).await;
    let notifier = WatchedNotifier::with_binge_poller(
        Arc::clone(&store),
        BingePoller::new(Duration::from_millis(200), Duration::from_millis(300)),
    );
    let runner = tokio::spawn(Arc::clone(&notifier).run(notifier_authority(&store)));
    let count = |event: &'static str| {
        let received = Arc::clone(&received);
        move || {
            sent(&received)
                .iter()
                .filter(|body| body.get("event").and_then(Value::as_str) == Some(event))
                .count()
        }
    };
    let polls = count("binge_status");
    let deliveries = count("delivered");
    tokio::time::timeout(Duration::from_secs(5), async {
        while polls() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the owner polls");
    for round in 1..=2 {
        store
            .enqueue_watched(r#"{"event":"delivered"}"#)
            .await
            .expect("enqueue");
        notifier.wake();
        tokio::time::timeout(Duration::from_secs(5), async {
            while deliveries() < round {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("delivered while the poll hangs");
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    assert!(polls() >= 2, "a timed-out poll does not block the next one");
    runner.abort();
}

/// While a node in the roster does not advertise the binge capability on
/// its current heartbeat, the poller reads nothing and fills nothing; after
/// a rollback it stops again and leaves the mirror as it was.
#[tokio::test]
async fn the_mirror_waits_for_every_node_to_advertise_binge() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("plurx.db");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&path).expect("store"));
    let roster = rusqlite::Connection::open(&path).expect("roster connection");
    roster
        .execute_batch(
            "CREATE TABLE cluster_nodes(node_id TEXT PRIMARY KEY, last_seen_at INTEGER, removed_at INTEGER);
             CREATE TABLE cluster_node_capabilities(node_id TEXT, capability TEXT, last_seen_at INTEGER,
               PRIMARY KEY(node_id, capability));
             INSERT INTO cluster_nodes VALUES('a', 100, NULL), ('b', 100, NULL), ('gone', 5, 6);",
        )
        .expect("roster");
    roster
        .execute(
            "INSERT INTO cluster_node_capabilities VALUES('a', ?1, 100)",
            [BINGE_CAPABILITY],
        )
        .expect("a advertises binge");
    let received = Received::default();
    let base = curator_fake(
        script(|body| {
            if body.get("kind").is_some() {
                ok(json!({"matched": true, "state": "none"}))
            } else {
                ok(json!({"plans": [], "plan_shows": [{"plan_id": 41, "tmdb": 95_396}]}))
            }
        }),
        Arc::clone(&received),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;

    assert_eq!(
        poll_once(store.as_ref()).await.expect("poll"),
        PollOutcome::Upgrading
    );
    assert!(store.binge_plan_shows().await.expect("mirror").is_empty());
    assert!(
        sent(&received).is_empty(),
        "nothing is read while upgrading"
    );

    roster
        .execute(
            "INSERT INTO cluster_node_capabilities VALUES('b', ?1, 100)",
            [BINGE_CAPABILITY],
        )
        .expect("b advertises binge");
    assert_eq!(
        poll_once(store.as_ref()).await.expect("poll"),
        PollOutcome::Polled { plans: 1 },
        "a removed node does not hold the gate"
    );

    // An older binary's heartbeat moves `last_seen_at` without the row.
    roster
        .execute(
            "UPDATE cluster_nodes SET last_seen_at=200 WHERE node_id='b'",
            [],
        )
        .expect("rollback heartbeat");
    assert_eq!(
        poll_once(store.as_ref()).await.expect("poll"),
        PollOutcome::Upgrading
    );
    assert_eq!(
        store.binge_plan_shows().await.expect("mirror"),
        vec![mirror(41, Some(95_396), None)],
        "a rollback stops the poller but clears nothing"
    );
}

/// Deliver every due row as Curator accepting it.
async fn deliver_all(store: &dyn Store) {
    loop {
        let due = store.due_watched(50).await.expect("claim");
        if due.is_empty() {
            return;
        }
        for entry in due {
            store
                .settle_watched(&OutboxEntry {
                    attempts: 1,
                    status: "ok".into(),
                    next_at: 0,
                    ..entry
                })
                .await
                .expect("settle");
        }
    }
}

/// A delivered start becomes membership when the per-show read names its
/// sender as the requester of the plan: the poller makes the requested
/// member with its join marker and, the same poll, reads them by id and
/// activates them. Someone else's earlier start on the show is absorbed.
#[tokio::test]
async fn the_poller_turns_a_delivered_start_into_membership() {
    let store = memory_store();
    let (show, _) = planned_show(store.as_ref()).await;
    let starter = user(store.as_ref(), "sam", false).await;
    let other = user(store.as_ref(), "mia", false).await;
    let starter_wire = wire(store.as_ref(), starter).await;
    wire(store.as_ref(), other).await;
    let at = now() - 60;
    for (id, who) in [("s_sam", starter), ("s_mia", other)] {
        assert_eq!(
            store
                .binge_start(&BingeStartRequest {
                    start_id: id,
                    user_id: who,
                    show_item: show,
                    from: FROM,
                    invitations: &[],
                    at,
                })
                .await
                .expect("start"),
            BingeStartOutcome::Started { invitations: 0 }
        );
    }
    deliver_all(store.as_ref()).await;
    let requester = starter_wire.clone();
    let received = Received::default();
    let base = curator_fake(
        script(move |body| {
            if body.get("kind").is_none() {
                ok(json!({"plans": [], "plan_shows": [{"plan_id": 41, "tmdb": 95_396}]}))
            } else if body.get("user_id").is_some() {
                ok(json!({"matched": true, "plan_id": 41, "state": "active",
                          "requested_by": {"user_id": requester},
                          "members": [{"user_id": requester, "state": "active"}]}))
            } else {
                ok(json!({"matched": true, "plan_id": 41, "state": "active",
                          "requested_by": {"user_id": requester}}))
            }
        }),
        Arc::clone(&received),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;

    poll_once(store.as_ref()).await.expect("poll");
    let members = store.binge_members(41).await.expect("members");
    assert_eq!(members.len(), 1);
    assert_eq!(
        (members[0].user_id, members[0].state),
        (starter, BingeMemberState::Active)
    );
    assert!(store
        .binge_start_intents(starter)
        .await
        .expect("intents")
        .is_empty());
    assert!(
        store
            .binge_start_intents(other)
            .await
            .expect("intents")
            .is_empty(),
        "an earlier start on the show was absorbed"
    );
}

/// A plan the owner opened names no requester: the poller drops the start
/// it absorbed at once (no week-long "starting"), and a join on it becomes
/// active as soon as Curator shows the person active.
#[tokio::test]
async fn an_opened_plan_absorbs_a_start_and_takes_a_join() {
    let store = memory_store();
    let (show, _) = planned_show(store.as_ref()).await;
    let starter = user(store.as_ref(), "sam", false).await;
    let joiner = user(store.as_ref(), "mia", false).await;
    wire(store.as_ref(), starter).await;
    let joiner_wire = wire(store.as_ref(), joiner).await;
    store
        .binge_start(&BingeStartRequest {
            start_id: "s_sam",
            user_id: starter,
            show_item: show,
            from: FROM,
            invitations: &[],
            at: now() - 60,
        })
        .await
        .expect("start");
    deliver_all(store.as_ref()).await;
    let received = Received::default();
    let base = curator_fake(
        script(move |body| {
            if body.get("kind").is_none() {
                ok(json!({"plans": [], "open_plans": [], "plan_shows": [{"plan_id": 41, "tmdb": 95_396}]}))
            } else if body.get("user_id").is_some() {
                ok(json!({"matched": true, "plan_id": 41, "state": "active", "open": true,
                          "requested_by": null,
                          "members": [{"user_id": joiner_wire, "state": "active"}]}))
            } else {
                ok(json!({"matched": true, "plan_id": 41, "state": "dormant", "waiting": "join",
                          "open": true, "requested_by": null}))
            }
        }),
        Arc::clone(&received),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;

    poll_once(store.as_ref()).await.expect("poll");
    assert!(
        store
            .binge_start_intents(starter)
            .await
            .expect("intents")
            .is_empty(),
        "the opened plan absorbed the start"
    );
    assert!(store.binge_members(41).await.expect("members").is_empty());

    assert!(matches!(
        store
            .binge_join(joiner, show, FROM, now())
            .await
            .expect("join"),
        BingeJoinOutcome::Asked { plan_id: 41 }
    ));
    deliver_all(store.as_ref()).await;
    poll_once(store.as_ref()).await.expect("poll");
    let members = store.binge_members(41).await.expect("members");
    assert_eq!(
        members
            .iter()
            .map(|member| (member.user_id, member.state))
            .collect::<Vec<_>>(),
        vec![(joiner, BingeMemberState::Active)]
    );
}

/// Starts expire only after a supported poll: an older Curator's answer
/// leaves them alone.
#[tokio::test]
async fn starts_expire_only_on_a_supported_poll() {
    let store = memory_store();
    let (show, _) = planned_show(store.as_ref()).await;
    let starter = user(store.as_ref(), "sam", false).await;
    wire(store.as_ref(), starter).await;
    store
        .binge_start(&BingeStartRequest {
            start_id: "s_old",
            user_id: starter,
            show_item: show,
            from: FROM,
            invitations: &[],
            at: now() - START_INTENT_TTL_SECS - 60,
        })
        .await
        .expect("start");
    let supported = Arc::new(AtomicBool::new(false));
    let answers = Arc::clone(&supported);
    let base = curator_fake(
        script(move |_| {
            if answers.load(Ordering::SeqCst) {
                ok(json!({"plans": [], "plan_shows": []}))
            } else {
                ok(json!({"matched": false}))
            }
        }),
        Received::default(),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;
    poll_once(store.as_ref()).await.expect("unsupported poll");
    assert_eq!(
        store
            .binge_start_intents(starter)
            .await
            .expect("kept")
            .len(),
        1
    );
    supported.store(true, Ordering::SeqCst);
    poll_once(store.as_ref()).await.expect("poll");
    assert!(store
        .binge_start_intents(starter)
        .await
        .expect("expired")
        .is_empty());
}

/// A plan declined before any poll saw it: the accepted start goes on the
/// next poll, withdrawn or not, with its invitations, so its sender is not
/// left waiting. A plan opened since the mirror was read keeps its start.
#[tokio::test]
async fn a_start_declined_before_the_first_poll_is_finished() {
    for withdrawn in [false, true] {
        let store = memory_store();
        let (show, _) = planned_show(store.as_ref()).await;
        let asker = user(store.as_ref(), "mia", false).await;
        let friend = user(store.as_ref(), "bo", false).await;
        wire(store.as_ref(), asker).await;
        store
            .binge_start(&BingeStartRequest {
                start_id: "s_mia",
                user_id: asker,
                show_item: show,
                from: FROM,
                invitations: &[("i_bo".to_owned(), friend)],
                at: now() - 60,
            })
            .await
            .expect("start");
        deliver_all(store.as_ref()).await;
        if withdrawn {
            store
                .binge_leave(asker, show, now())
                .await
                .expect("withdraw");
        }
        let open = Arc::new(AtomicBool::new(true));
        let answers = Arc::clone(&open);
        let received = Received::default();
        let base = curator_fake(
            script(move |body| {
                ok(match body.get("kind") {
                    None => json!({"plans": [], "plan_shows": []}),
                    Some(_) if answers.load(Ordering::SeqCst) => {
                        json!({"matched": true, "plan_id": 41, "state": "pending_approval"})
                    }
                    Some(_) => json!({"matched": true, "state": "none"}),
                })
            }),
            Arc::clone(&received),
            false,
        )
        .await;
        pair(store.as_ref(), &base).await;
        let left = || async {
            (
                store
                    .binge_start_intents(asker)
                    .await
                    .expect("starts")
                    .len(),
                store
                    .binge_invitation_list_for(friend)
                    .await
                    .expect("invitations")
                    .len(),
            )
        };
        poll_once(store.as_ref()).await.expect("poll");
        assert_eq!(left().await, (1, 1), "open: the next poll will mirror it");
        open.store(false, Ordering::SeqCst);
        poll_once(store.as_ref()).await.expect("poll");
        assert_eq!(left().await, (0, 0), "withdrawn: {withdrawn}");
        assert!(sent(&received)
            .iter()
            .all(|body| body.get("user_id").is_none()));
    }
}

/// Once the show has no open plan, the person whose start Curator received
/// is named on its read, so Curator can tell them why it was declined.
/// Everyone else stays anonymous, and so do they while a plan is open.
#[tokio::test]
async fn the_person_who_asked_is_named_once_their_plan_is_gone() {
    let store = memory_store();
    let (show, _) = planned_show(store.as_ref()).await;
    let asker = user(store.as_ref(), "mia", false).await;
    let stranger = user(store.as_ref(), "bo", false).await;
    let asker_wire = wire(store.as_ref(), asker).await;
    wire(store.as_ref(), stranger).await;
    store
        .binge_start(&BingeStartRequest {
            start_id: "s_mia",
            user_id: asker,
            show_item: show,
            from: FROM,
            invitations: &[],
            at: now() - 60,
        })
        .await
        .expect("start");
    let received = Received::default();
    let base = curator_fake(
        script(|body| {
            ok(match body.get("user_id") {
                Some(_) => json!({"matched": true, "plan_id": 41, "state": "declined",
                                  "declined_reason": "No room until January"}),
                None => json!({"matched": true, "state": "none"}),
            })
        }),
        Arc::clone(&received),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;
    let ids = show_ids();
    let read = |who: i64| {
        let store = Arc::clone(&store);
        let ids = ids.clone();
        async move {
            match BingeClient::new(store).status(Some(who), Some(&ids)).await {
                Ok(BingeStatus::Answer(answer)) => answer["state"].clone(),
                other => panic!("{other:?}"),
            }
        }
    };
    assert_eq!(read(asker).await, "none", "Curator does not have it yet");
    deliver_all(store.as_ref()).await;
    assert_eq!(read(asker).await, "declined");
    assert_eq!(read(stranger).await, "none");
    store
        .replace_plan_shows(&[mirror(42, Some(95_396), None)], 10)
        .await
        .expect("a new plan");
    assert_eq!(read(asker).await, "none", "not in the plan open now");
    let named = sent(&received)
        .iter()
        .filter_map(|body| body.get("user_id").cloned())
        .collect::<Vec<_>>();
    assert_eq!(named, vec![json!(asker_wire)]);
}

/// An admin's read says `"admin": true`; a member's does not, and the cache
/// can be told to forget a show after a write.
#[tokio::test]
async fn an_admins_read_says_so_and_a_forgotten_show_is_read_again() {
    let store = memory_store();
    planned_show(store.as_ref()).await;
    let member = user(store.as_ref(), "mia", false).await;
    let admin = user(store.as_ref(), "paul", true).await;
    store
        .replace_plan_shows(&[mirror(41, Some(95_396), None)], 10)
        .await
        .expect("plan");
    store
        .binge_member_activate(41, member, FROM, 20)
        .await
        .expect("active");
    let received = Received::default();
    let base = curator_fake(
        script(|_| ok(json!({"matched": true, "plan_id": 41, "state": "active"}))),
        Arc::clone(&received),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;
    let client = BingeClient::new(Arc::clone(&store));
    let show = show_ids();
    for asker in [member, admin] {
        client.status(Some(asker), Some(&show)).await.expect("read");
    }
    let flags = sent(&received)
        .iter()
        .map(|body| body.get("admin").cloned())
        .collect::<Vec<_>>();
    assert_eq!(flags, vec![None, Some(json!(true))]);
    client.forget(&show);
    client
        .status(Some(member), Some(&show))
        .await
        .expect("read");
    assert_eq!(sent(&received).len(), 3, "forgotten, so read again");
}

/// One curator mode per answer: plans, `matched:false`, or a 5xx.
const PLANS: u8 = 0;
const NO_PLANS: u8 = 1;
const FAILING: u8 = 2;

/// A store with plan 41 on the planned show and `ada` an active member with
/// a wire id, paired to a Curator answering by `mode`.
async fn snapshot_setup(mode: Arc<AtomicU8>) -> (Arc<dyn Store>, String) {
    let store = memory_store();
    store.instance_id().await.expect("issuer");
    planned_show(store.as_ref()).await;
    let ada = user(store.as_ref(), "ada", false).await;
    let ada_wire = wire(store.as_ref(), ada).await;
    store
        .replace_plan_shows(&[mirror(41, Some(95_396), None)], 10)
        .await
        .expect("plan");
    assert!(store
        .binge_member_activate(41, ada, FROM, 20)
        .await
        .expect("ada"));
    let base = curator_fake(
        script(move |body| match mode.load(Ordering::Relaxed) {
            FAILING => (StatusCode::INTERNAL_SERVER_ERROR, String::new()),
            NO_PLANS => ok(json!({"matched": false})),
            _ => match body.get("user_id").and_then(Value::as_str) {
                Some(id) => ok(json!({"matched": true, "plan_id": 41, "state": "active",
                                  "members": [{"user_id": id, "state": "active"}]})),
                None if body.get("kind").is_some() => {
                    ok(json!({"matched": true, "plan_id": 41, "state": "active"}))
                }
                None => ok(json!({"plans": [], "plan_shows": [{"plan_id": 41, "tmdb": 95_396}]})),
            },
        }),
        Received::default(),
        false,
    )
    .await;
    pair(store.as_ref(), &base).await;
    (store, ada_wire)
}

/// The `binge_sync` bodies queued (claimed to read them).
async fn snapshots(store: &dyn Store) -> Vec<Value> {
    store
        .due_watched(50)
        .await
        .expect("claim")
        .into_iter()
        .map(|entry| serde_json::from_str::<Value>(&entry.payload).expect("json"))
        .filter(|body| body["event"] == "binge_sync")
        .collect()
}

/// One poll task on the owner, waited for.
async fn poll_task(poller: &BingePoller, store: &Arc<dyn Store>) {
    poller.wake();
    poller.on_owner_pass(store, CancellationToken::new());
    poller.finished().await;
}

/// The poll task queues snapshots only while the last poll that read
/// Curator found plans: not after `matched:false`, nor after a failed poll
/// following it; after a supported poll; and after a failed poll following
/// a supported one, so an unreachable Curator still finds a fresh snapshot.
#[tokio::test]
async fn the_poll_task_queues_snapshots_only_while_curator_has_plans() {
    let mode = Arc::new(AtomicU8::new(NO_PLANS));
    let (store, ada_wire) = snapshot_setup(Arc::clone(&mode)).await;
    let poller = BingePoller::new(Duration::from_secs(3600), Duration::from_secs(10));
    poll_task(&poller, &store).await;
    assert_eq!(poller.curator_has_plans(), Some(false));
    assert!(snapshots(store.as_ref()).await.is_empty(), "unsupported");
    mode.store(FAILING, Ordering::Relaxed);
    poll_task(&poller, &store).await;
    assert_eq!(poller.curator_has_plans(), Some(false));
    assert!(
        snapshots(store.as_ref()).await.is_empty(),
        "a failed poll after an unsupported one"
    );
    mode.store(PLANS, Ordering::Relaxed);
    poll_task(&poller, &store).await;
    assert_eq!(poller.curator_has_plans(), Some(true));
    let queued = snapshots(store.as_ref()).await;
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(queued[0]["plan_id"], 41);
    assert_eq!(queued[0]["members"][0]["user_id"], ada_wire.as_str());

    let mode = Arc::new(AtomicU8::new(FAILING));
    let (store, _) = snapshot_setup(Arc::clone(&mode)).await;
    let poller = BingePoller::new(Duration::from_secs(3600), Duration::from_secs(10));
    poller.set_curator_has_plans(Some(true));
    poll_task(&poller, &store).await;
    assert_eq!(poller.curator_has_plans(), Some(true));
    assert_eq!(
        snapshots(store.as_ref()).await.len(),
        1,
        "a failed poll after a supported one still queues"
    );
    assert_eq!(
        sync_once(store.as_ref(), true).await.expect("again"),
        SyncOutcome::Queued {
            holders: 0,
            snapshots: 0
        },
        "one snapshot per plan while the last is under 14 minutes old"
    );
}

/// A cluster mid-upgrade queues no snapshot and no holder, and deletes the
/// pending snapshots an older drain that may take the lease would send
/// without checking them.
#[tokio::test]
async fn mid_upgrade_no_snapshot_is_queued_and_pending_ones_go() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("plurx.db");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&path).expect("store"));
    store.instance_id().await.expect("issuer");
    planned_show(store.as_ref()).await;
    let ada = user(store.as_ref(), "ada", false).await;
    wire(store.as_ref(), ada).await;
    store
        .replace_plan_shows(&[mirror(41, Some(95_396), None)], 10)
        .await
        .expect("plan");
    assert!(store
        .binge_member_activate(41, ada, FROM, 20)
        .await
        .expect("ada"));
    assert_eq!(
        sync_once(store.as_ref(), false).await.expect("no plans"),
        SyncOutcome::NoPlans
    );
    assert_eq!(
        sync_once(store.as_ref(), true).await.expect("ready"),
        SyncOutcome::Queued {
            holders: 0,
            snapshots: 1
        }
    );
    let roster = rusqlite::Connection::open(&path).expect("roster connection");
    roster
        .execute_batch(
            "CREATE TABLE cluster_nodes(node_id TEXT PRIMARY KEY, last_seen_at INTEGER, removed_at INTEGER);
             CREATE TABLE cluster_node_capabilities(node_id TEXT, capability TEXT, last_seen_at INTEGER,
               PRIMARY KEY(node_id, capability));
             INSERT INTO cluster_nodes VALUES('a', 100, NULL);",
        )
        .expect("roster without binge");
    assert_eq!(
        sync_once(store.as_ref(), true).await.expect("sync"),
        SyncOutcome::Upgrading { cleared: 1 }
    );
    assert_eq!(
        store.watched_outbox_counts().await.expect("counts"),
        (0, 0, 0),
        "the pending snapshot went"
    );
}
