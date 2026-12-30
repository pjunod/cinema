//! Device sign-in requests on both backends
//! (`docs/features/DEVICE-SIGN-IN.md`): the caps, one claimant, the claimant's
//! authority over the decision, single redemption into an ordinary login
//! token, expiry and pruning, and the nearby prompt's opt-in and closing.
use super::*;
use plurx_core::store::{
    DeviceSignInDecision, DeviceSignInDecisionOutcome, DeviceSignInRedemption, DeviceSignInStatus,
    NewDeviceSignIn, TokenAudience, TokenAuthentication, DEVICE_SIGN_IN_MAX_LIVE,
    DEVICE_SIGN_IN_MAX_PER_ADDRESS, DEVICE_SIGN_IN_MAX_PER_PROXY, DEVICE_SIGN_IN_TTL_SECS,
};

const DEVICE: &str = "Apple TV";

fn digest(label: &str) -> String {
    plurx_core::auth::hash_token(label)
}

fn secret(id: &str) -> String {
    digest(&format!("secret-{id}"))
}

fn code(id: &str) -> String {
    digest(&format!("code-{id}"))
}

fn request(id: &str, address: &str, now: i64) -> NewDeviceSignIn {
    NewDeviceSignIn {
        id: id.to_owned(),
        secret_hash: secret(id),
        code_hash: code(id),
        device: Some(DEVICE.to_owned()),
        address: address.parse().expect("address"),
        address_proxied: false,
        nearby: false,
        created_at: now,
        expires_at: now + DEVICE_SIGN_IN_TTL_SECS,
    }
}

fn redemption(id: &str, token: &str, now: i64) -> DeviceSignInRedemption {
    DeviceSignInRedemption {
        id: id.to_owned(),
        secret_hash: secret(id),
        token_hash: digest(token),
        now,
    }
}

/// An account with one sign-in; returns its id and the token's digest.
async fn signed_in(store: &Arc<dyn Store>, name: &str) -> (i64, String) {
    let user = store
        .create_user(name, "hash", false)
        .await
        .expect("account");
    let token = digest(&format!("token-{name}"));
    store
        .create_token(&token, user.id, Some("phone"))
        .await
        .expect("sign-in");
    (user.id, token)
}

async fn status(store: &Arc<dyn Store>, id: &str, now: i64) -> DeviceSignInStatus {
    store
        .device_sign_in_progress(id, &secret(id), now)
        .await
        .expect("progress")
        .expect("known request")
        .status
}

async fn authenticates(store: &Arc<dyn Store>, token: &str) -> bool {
    matches!(
        store
            .authenticate_token_for(&digest(token), TokenAudience::Native)
            .await
            .expect("authenticate"),
        TokenAuthentication::Authenticated(_)
    )
}

/// Start, claim and approve `id` as the given sign-in.
async fn approved(store: &Arc<dyn Store>, id: &str, user_id: i64, token: &str, now: i64) {
    assert!(store
        .create_device_sign_in(request(id, "192.168.1.40", now))
        .await
        .expect("start"));
    store
        .claim_device_sign_in(&code(id), user_id, token, now)
        .await
        .expect("claim")
        .expect("live request");
    assert_eq!(
        store
            .decide_device_sign_in(id, user_id, token, DeviceSignInDecision::Approve, now)
            .await
            .expect("approve"),
        DeviceSignInDecisionOutcome::Recorded
    );
}

#[tokio::test]
async fn device_sign_in_becomes_one_ordinary_login_token() {
    for_each_backend(|store, backend| async move {
        let now = unix_seconds();
        let (user_id, token) = signed_in(&store, "approver").await;
        assert!(store
            .create_device_sign_in(request("r1", "192.168.1.40", now))
            .await
            .expect("start"));
        assert_eq!(
            status(&store, "r1", now).await,
            DeviceSignInStatus::Pending,
            "{backend}"
        );
        assert!(
            store
                .device_sign_in_progress("r1", &secret("other"), now)
                .await
                .expect("wrong secret")
                .is_none(),
            "{backend}"
        );
        // Neither an unscanned nor a scanned request can be redeemed.
        assert!(store
            .redeem_device_sign_in(&redemption("r1", "early", now))
            .await
            .expect("early redemption")
            .is_none());
        let claimed = store
            .claim_device_sign_in(&code("r1"), user_id, &token, now)
            .await
            .expect("claim")
            .expect("live request");
        assert_eq!(claimed.id, "r1", "{backend}");
        assert_eq!(claimed.device.as_deref(), Some(DEVICE), "{backend}");
        assert_eq!(claimed.address, "192.168.1.40", "{backend}");
        assert!(!claimed.address_proxied, "{backend}");
        assert_eq!(
            claimed.expires_at,
            now + DEVICE_SIGN_IN_TTL_SECS,
            "{backend}"
        );
        assert_eq!(status(&store, "r1", now).await, DeviceSignInStatus::Scanned);
        assert!(store
            .redeem_device_sign_in(&redemption("r1", "early", now))
            .await
            .expect("early redemption")
            .is_none());
        assert_eq!(
            store
                .decide_device_sign_in("r1", user_id, &token, DeviceSignInDecision::Approve, now)
                .await
                .expect("approve"),
            DeviceSignInDecisionOutcome::Recorded,
            "{backend}"
        );
        assert_eq!(
            status(&store, "r1", now).await,
            DeviceSignInStatus::Approved
        );
        let mut wrong = redemption("r1", "early", now);
        wrong.secret_hash = secret("other");
        assert!(store
            .redeem_device_sign_in(&wrong)
            .await
            .expect("wrong secret")
            .is_none());

        // Two polls in the same second: exactly one token comes to exist.
        let (first, second) = (
            redemption("r1", "new-a", now),
            redemption("r1", "new-b", now),
        );
        let (first, second) = tokio::join!(
            store.redeem_device_sign_in(&first),
            store.redeem_device_sign_in(&second)
        );
        let (first, second) = (first.expect("first"), second.expect("second"));
        assert!(first.is_some() ^ second.is_some(), "{backend}");
        assert_eq!(
            first.or(second).expect("one redemption").id,
            user_id,
            "{backend}"
        );
        assert!(
            authenticates(&store, "new-a").await ^ authenticates(&store, "new-b").await,
            "{backend}"
        );
        assert!(!authenticates(&store, "early").await, "{backend}");
        assert_eq!(
            status(&store, "r1", now).await,
            DeviceSignInStatus::Expired,
            "{backend}: spent"
        );
        assert!(store
            .redeem_device_sign_in(&redemption("r1", "later", now + 1))
            .await
            .expect("replay")
            .is_none());
        let devices = store
            .list_tokens_for_user(user_id)
            .await
            .expect("inventory");
        assert_eq!(devices.len(), 2, "{backend}");
        let row = devices
            .iter()
            .find(|row| row.device.as_deref() == Some(DEVICE))
            .expect("the new device is listed");
        assert_eq!((row.created_at, row.last_seen_at), (now, now), "{backend}");

        // The new sign-in stands on its own once the approver signs out.
        store.delete_token(&token).await.expect("approver sign-out");
        assert!(
            authenticates(&store, "new-a").await || authenticates(&store, "new-b").await,
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn device_sign_in_belongs_to_the_first_sign_in_that_claims_it() {
    for_each_backend(|store, backend| async move {
        let now = unix_seconds();
        let (user_id, token) = signed_in(&store, "claimant").await;
        let (rival_id, rival) = signed_in(&store, "rival").await;
        // The same account on a second device is a different sign-in too.
        let sibling = digest("claimant-tablet");
        store
            .create_token(&sibling, user_id, Some("tablet"))
            .await
            .expect("second sign-in");
        assert!(store
            .create_device_sign_in(request("r1", "192.168.1.40", now))
            .await
            .expect("start"));
        // A bearer that no longer exists, or is not this user's, cannot claim.
        for (user_id, token) in [(user_id, digest("gone")), (rival_id, token.clone())] {
            assert!(store
                .claim_device_sign_in(&code("r1"), user_id, &token, now)
                .await
                .expect("claim")
                .is_none());
        }
        assert_eq!(status(&store, "r1", now).await, DeviceSignInStatus::Pending);
        for _ in 0..2 {
            assert!(
                store
                    .claim_device_sign_in(&code("r1"), user_id, &token, now)
                    .await
                    .expect("claim")
                    .is_some(),
                "{backend}: the claimant may look again"
            );
        }
        for (user_id, token) in [(rival_id, &rival), (user_id, &sibling)] {
            assert!(
                store
                    .claim_device_sign_in(&code("r1"), user_id, token, now)
                    .await
                    .expect("claim")
                    .is_none(),
                "{backend}"
            );
            for decision in [DeviceSignInDecision::Approve, DeviceSignInDecision::Deny] {
                assert_eq!(
                    store
                        .decide_device_sign_in("r1", user_id, token, decision, now)
                        .await
                        .expect("decide"),
                    DeviceSignInDecisionOutcome::Unknown,
                    "{backend}"
                );
            }
        }
        let decide = |decision| {
            let (store, token) = (Arc::clone(&store), token.clone());
            async move {
                store
                    .decide_device_sign_in("r1", user_id, &token, decision, now)
                    .await
                    .expect("decide")
            }
        };
        assert_eq!(
            decide(DeviceSignInDecision::Deny).await,
            DeviceSignInDecisionOutcome::Recorded
        );
        assert_eq!(status(&store, "r1", now).await, DeviceSignInStatus::Denied);
        assert_eq!(
            decide(DeviceSignInDecision::Approve).await,
            DeviceSignInDecisionOutcome::Gone,
            "{backend}: a decision is final"
        );
        assert!(store
            .claim_device_sign_in(&code("r1"), user_id, &token, now)
            .await
            .expect("claim")
            .is_none());
        assert!(store
            .redeem_device_sign_in(&redemption("r1", "denied", now))
            .await
            .expect("redeem")
            .is_none());
    })
    .await;
}

#[tokio::test]
async fn device_sign_in_dies_with_its_deadline_and_its_approver() {
    for_each_backend(|store, backend| async move {
        let now = unix_seconds();
        let deadline = now + DEVICE_SIGN_IN_TTL_SECS;
        let (user_id, token) = signed_in(&store, "approver").await;
        assert!(store
            .create_device_sign_in(request("unclaimed", "192.168.1.40", now))
            .await
            .expect("start"));
        assert!(store
            .claim_device_sign_in(&code("unclaimed"), user_id, &token, deadline)
            .await
            .expect("late claim")
            .is_none());
        store
            .claim_device_sign_in(&code("unclaimed"), user_id, &token, now)
            .await
            .expect("claim")
            .expect("live request");
        assert_eq!(
            store
                .decide_device_sign_in(
                    "unclaimed",
                    user_id,
                    &token,
                    DeviceSignInDecision::Approve,
                    deadline
                )
                .await
                .expect("late approval"),
            DeviceSignInDecisionOutcome::Gone,
            "{backend}"
        );

        approved(&store, "late", user_id, &token, now).await;
        assert_eq!(
            status(&store, "late", deadline).await,
            DeviceSignInStatus::Expired
        );
        assert!(store
            .redeem_device_sign_in(&redemption("late", "late", deadline))
            .await
            .expect("late redemption")
            .is_none());

        approved(&store, "orphan", user_id, &token, now).await;
        store.delete_token(&token).await.expect("approver sign-out");
        assert_eq!(
            status(&store, "orphan", now).await,
            DeviceSignInStatus::Expired,
            "{backend}"
        );
        assert!(store
            .redeem_device_sign_in(&redemption("orphan", "orphan", now))
            .await
            .expect("orphaned redemption")
            .is_none());
        assert!(!authenticates(&store, "late").await, "{backend}");
        assert!(!authenticates(&store, "orphan").await, "{backend}");

        assert_eq!(
            store
                .prune_device_sign_ins(deadline)
                .await
                .expect("early prune"),
            0,
            "{backend}"
        );
        assert_eq!(
            store
                .prune_device_sign_ins(deadline + 1)
                .await
                .expect("prune"),
            3,
            "{backend}"
        );
        assert!(store
            .device_sign_in_progress("late", &secret("late"), now)
            .await
            .expect("progress")
            .is_none());

        // Deleting the account takes its requests with it.
        let (doomed, doomed_token) = signed_in(&store, "doomed").await;
        approved(&store, "doomed", doomed, &doomed_token, now).await;
        store.delete_user(doomed).await.expect("delete account");
        assert!(store
            .device_sign_in_progress("doomed", &secret("doomed"), now)
            .await
            .expect("progress")
            .is_none());
    })
    .await;
}

#[tokio::test]
async fn device_sign_in_starts_are_capped_per_address_and_overall() {
    for_each_backend(|store, backend| async move {
        let now = unix_seconds();
        let start = |id: String, address: String, now: i64| {
            let store = Arc::clone(&store);
            async move {
                store
                    .create_device_sign_in(request(&id, &address, now))
                    .await
                    .expect("start")
            }
        };
        let one = "192.168.1.40";
        for index in 0..DEVICE_SIGN_IN_MAX_PER_ADDRESS {
            assert!(start(format!("a{index}"), one.into(), now).await);
        }
        assert!(!start("a-over".into(), one.into(), now).await, "{backend}");
        assert!(
            !start("a-mapped".into(), format!("::ffff:{one}"), now).await,
            "{backend}: the same host on a dual-stack listener"
        );
        // A declined request frees its place.
        let (user_id, token) = signed_in(&store, "decliner").await;
        store
            .claim_device_sign_in(&code("a0"), user_id, &token, now)
            .await
            .expect("claim")
            .expect("live request");
        store
            .decide_device_sign_in("a0", user_id, &token, DeviceSignInDecision::Deny, now)
            .await
            .expect("deny");
        assert!(start("a-freed".into(), one.into(), now).await, "{backend}");
        assert!(!start("a-over".into(), one.into(), now).await, "{backend}");

        // An IPv6 caller is its /64, but is shown whole.
        for index in 0..DEVICE_SIGN_IN_MAX_PER_ADDRESS {
            assert!(start(format!("v6-{index}"), format!("2001:db8:1:2::{index}"), now).await);
        }
        assert!(
            !start("v6-over".into(), "2001:db8:1:2:ffff::1".into(), now).await,
            "{backend}"
        );
        assert!(
            start("v6-next".into(), "2001:db8:1:3::1".into(), now).await,
            "{backend}"
        );
        let shown = store
            .claim_device_sign_in(&code("v6-4"), user_id, &token, now)
            .await
            .expect("claim")
            .expect("live request");
        assert_eq!(shown.address, "2001:db8:1:2::4", "{backend}");

        // People behind one proxy share its address, and its larger cap.
        let proxied = |id: String| {
            let store = Arc::clone(&store);
            async move {
                let mut request = request(&id, one, now);
                request.address_proxied = true;
                store.create_device_sign_in(request).await.expect("start")
            }
        };
        for index in 0..DEVICE_SIGN_IN_MAX_PER_PROXY {
            assert!(proxied(format!("p{index}")).await, "{backend}: {index}");
        }
        assert!(!proxied("p-over".into()).await, "{backend}");

        let used = 2 * DEVICE_SIGN_IN_MAX_PER_ADDRESS + 1 + DEVICE_SIGN_IN_MAX_PER_PROXY;
        for index in used..DEVICE_SIGN_IN_MAX_LIVE {
            let address = format!("10.0.{}.{}", index / 256, index % 256);
            assert!(start(format!("b{index}"), address, now).await);
        }
        assert!(
            !start("full".into(), "10.9.9.9".into(), now).await,
            "{backend}"
        );
        // Expired requests hold no place, pruned or not.
        let later = now + DEVICE_SIGN_IN_TTL_SECS;
        assert!(start("next".into(), one.into(), later).await, "{backend}");
    })
    .await;
}

/// Start `id` open to the nearby prompt.
async fn start_nearby(store: &Arc<dyn Store>, id: &str, now: i64) -> bool {
    let mut request = request(id, "192.168.1.40", now);
    request.nearby = true;
    store.create_device_sign_in(request).await.expect("start")
}

async fn nearby_ids(store: &Arc<dyn Store>, now: i64) -> Vec<String> {
    store
        .nearby_device_sign_ins(now)
        .await
        .expect("nearby requests")
        .into_iter()
        .map(|request| request.id)
        .collect()
}

#[tokio::test]
async fn device_sign_in_nearby_lists_only_open_unclaimed_requests() {
    for_each_backend(|store, backend| async move {
        let now = unix_seconds();
        let (user_id, token) = signed_in(&store, "approver").await;
        let (_, rival) = signed_in(&store, "rival").await;
        // The ids do not sort in the order the requests came.
        assert!(start_nearby(&store, "z-first", now - 1).await);
        assert!(start_nearby(&store, "y-second", now).await);
        assert!(start_nearby(&store, "a-third", now).await);
        assert!(store
            .create_device_sign_in(request("quiet", "192.168.1.40", now))
            .await
            .expect("start"));
        assert_eq!(
            nearby_ids(&store, now).await,
            ["z-first", "y-second", "a-third"],
            "{backend}"
        );
        let one = store
            .nearby_device_sign_in("y-second", &rival, now)
            .await
            .expect("lookup")
            .expect("open request");
        assert_eq!(one.code_hash, code("y-second"), "{backend}");
        assert_eq!(one.device.as_deref(), Some(DEVICE), "{backend}");
        assert_eq!(one.address, "192.168.1.40", "{backend}");
        assert_eq!(one.expires_at, now + DEVICE_SIGN_IN_TTL_SECS, "{backend}");
        for id in ["quiet", "no-such-request"] {
            assert!(
                store
                    .nearby_device_sign_in(id, &rival, now)
                    .await
                    .expect("lookup")
                    .is_none(),
                "{backend}: {id}"
            );
        }
        // A request the cap refused opts in to nothing.
        assert!(start_nearby(&store, "fifth", now).await);
        assert!(!start_nearby(&store, "over", now).await, "{backend}");
        assert_eq!(nearby_ids(&store, now).await.len(), 4, "{backend}");

        // Claimed by code, closed, and expired requests are gone from it.
        store
            .claim_device_sign_in(&code("y-second"), user_id, &token, now)
            .await
            .expect("claim")
            .expect("live request");
        store
            .close_nearby_device_sign_in("fifth", now)
            .await
            .expect("close");
        let first_deadline = now - 1 + DEVICE_SIGN_IN_TTL_SECS;
        assert_eq!(
            nearby_ids(&store, first_deadline).await,
            ["a-third"],
            "{backend}"
        );
        for id in ["y-second", "fifth", "z-first"] {
            assert!(
                store
                    .nearby_device_sign_in(id, &rival, first_deadline)
                    .await
                    .expect("lookup")
                    .is_none(),
                "{backend}: {id}"
            );
        }
        // Its holder can still look it up, until it answers.
        let held = |now| store.nearby_device_sign_in("y-second", &token, now);
        assert!(held(now).await.expect("lookup").is_some(), "{backend}");
        store
            .decide_device_sign_in("y-second", user_id, &token, DeviceSignInDecision::Deny, now)
            .await
            .expect("deny");
        assert!(held(now).await.expect("lookup").is_none(), "{backend}");
        // The opt-ins go with their requests, and the count is of requests.
        assert_eq!(
            store
                .prune_device_sign_ins(now + DEVICE_SIGN_IN_TTL_SECS + 1)
                .await
                .expect("prune"),
            5,
            "{backend}"
        );
        assert!(nearby_ids(&store, now).await.is_empty(), "{backend}");
        assert!(
            start_nearby(&store, "a-third", now).await,
            "{backend}: no opt-in is left behind under a pruned id"
        );
    })
    .await;
}

#[tokio::test]
async fn device_sign_in_nearby_claim_needs_an_open_prompt_and_no_holder() {
    for_each_backend(|store, backend| async move {
        let now = unix_seconds();
        let (user_id, token) = signed_in(&store, "claimant").await;
        let (rival_id, rival) = signed_in(&store, "rival").await;
        let pick = |id: &'static str, user_id: i64, token: &str, now: i64| {
            let (store, token) = (Arc::clone(&store), token.to_owned());
            async move {
                store
                    .claim_nearby_device_sign_in(&code(id), user_id, &token, now)
                    .await
                    .expect("nearby claim")
            }
        };

        // A request that never opted in is not claimable this way.
        assert!(store
            .create_device_sign_in(request("quiet", "192.168.1.40", now))
            .await
            .expect("start"));
        assert!(pick("quiet", user_id, &token, now).await.is_none());

        // Closed: the prompt is over and the code still works.
        assert!(start_nearby(&store, "closed", now).await);
        for _ in 0..2 {
            store
                .close_nearby_device_sign_in("closed", now)
                .await
                .expect("close");
        }
        assert!(pick("closed", user_id, &token, now).await.is_none());
        assert_eq!(
            status(&store, "closed", now).await,
            DeviceSignInStatus::Pending,
            "{backend}"
        );
        assert!(
            store
                .claim_device_sign_in(&code("closed"), user_id, &token, now)
                .await
                .expect("claim by code")
                .is_some(),
            "{backend}"
        );

        assert!(start_nearby(&store, "open", now).await);
        let deadline = now + DEVICE_SIGN_IN_TTL_SECS;
        assert!(pick("open", user_id, &token, deadline).await.is_none());
        assert!(pick("open", rival_id, &token, now).await.is_none());
        let claimed = pick("open", user_id, &token, now)
            .await
            .expect("open request");
        assert_eq!(claimed.id, "open", "{backend}");
        assert_eq!(claimed.address, "192.168.1.40", "{backend}");
        assert_eq!(
            status(&store, "open", now).await,
            DeviceSignInStatus::Scanned,
            "{backend}"
        );
        assert_eq!(
            pick("open", user_id, &token, now + 1).await,
            Some(claimed),
            "{backend}: the holder may pick again"
        );
        assert!(
            pick("open", rival_id, &rival, now).await.is_none(),
            "{backend}"
        );
        // It is the same claim a code makes.
        assert_eq!(
            store
                .decide_device_sign_in("open", user_id, &token, DeviceSignInDecision::Approve, now)
                .await
                .expect("approve"),
            DeviceSignInDecisionOutcome::Recorded,
            "{backend}"
        );
        assert_eq!(
            store
                .redeem_device_sign_in(&redemption("open", "nearby", now))
                .await
                .expect("redeem")
                .expect("signed in")
                .id,
            user_id,
            "{backend}"
        );

        // Two sign-ins pick at once: one holds it.
        assert!(start_nearby(&store, "raced", now).await);
        let (mine, theirs) = tokio::join!(
            pick("raced", user_id, &token, now),
            pick("raced", rival_id, &rival, now)
        );
        assert!(mine.is_some() ^ theirs.is_some(), "{backend}");
    })
    .await;
}

/// The new device and the approver may reach different cluster nodes. One is
/// a learner in this process with a replica of its own; the other is the
/// voters' leader. Each takes each side once, and the learner answers for a
/// request its own replica does not hold yet.
#[cfg(feature = "cluster-read-cost-validation")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_sign_in_spans_two_nodes_while_one_replica_lags() {
    const KEY: &str = "sign-in.lagging";
    // put_settings' statement, which the learner's writer holds.
    const SAVE: &str = "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
                        ON CONFLICT(key) DO UPDATE SET \
                        value = excluded.value, updated_at = excluded.updated_at";
    async fn replica_rows(node: &super::applied_view::LaggingLearner, id: &str) -> i64 {
        let rows: Vec<I64Value> = node
            .client
            .query_map(
                "SELECT COUNT(*) AS value FROM device_sign_ins WHERE id = $1",
                hiqlite::params!(id.to_owned()),
            )
            .await
            .expect("local read of the learner's replica");
        rows[0].value
    }

    let _case = HIQLITE_CASE.lock().await;
    let node = super::applied_view::LaggingLearner::start().await;
    let learner: Arc<dyn Store> = node.store.clone();
    let leader: Arc<dyn Store> = Arc::new(open_contract_hiqlite_store(&node.cluster).await);
    let now = unix_seconds();
    let (user_id, token) = signed_in(&leader, "approver").await;
    let approve = |store: &Arc<dyn Store>, id: &'static str| {
        let (store, token) = (Arc::clone(store), token.clone());
        async move {
            store
                .claim_device_sign_in(&code(id), user_id, &token, now)
                .await
                .expect("claim")
                .expect("a request started on the other node");
            assert_eq!(status(&store, id, now).await, DeviceSignInStatus::Scanned);
            assert_eq!(
                store
                    .decide_device_sign_in(id, user_id, &token, DeviceSignInDecision::Approve, now)
                    .await
                    .expect("approve"),
                DeviceSignInDecisionOutcome::Recorded
            );
        }
    };

    // The learner's replica stops here, before the request exists.
    let (entered, release) = node
        .client
        .validation_hold_transaction_before_commit(
            SAVE.to_owned(),
            std::time::Instant::now() + Duration::from_secs(45),
        )
        .await
        .expect("hold the learner's writer");
    leader
        .put_settings(&[(KEY, "held")])
        .await
        .expect("the voters commit the held save");
    tokio::time::timeout(Duration::from_secs(30), entered)
        .await
        .expect("the learner's writer reaches the held save")
        .expect("hold entered");
    assert!(leader
        .create_device_sign_in(request("to-learner", "192.168.1.40", now))
        .await
        .expect("start on the leader"));
    approve(&learner, "to-learner").await;
    assert_eq!(
        status(&learner, "to-learner", now).await,
        DeviceSignInStatus::Approved
    );
    assert_eq!(
        replica_rows(&node, "to-learner").await,
        0,
        "the learner answered for a request its replica does not hold"
    );
    release.send(()).expect("release the learner's writer");

    // The other way round: started on the learner, approved on the leader.
    assert!(learner
        .create_device_sign_in(request("to-leader", "192.168.1.41", now))
        .await
        .expect("start on the learner"));
    approve(&leader, "to-leader").await;

    for (id, device, approver) in [
        ("to-learner", &leader, &learner),
        ("to-leader", &learner, &leader),
    ] {
        assert_eq!(
            status(device, id, now).await,
            DeviceSignInStatus::Approved,
            "{id}"
        );
        // One poll on each node at once still makes one sign-in.
        let (new, spare) = (format!("{id}-new"), format!("{id}-spare"));
        let (first, second) = (redemption(id, &new, now), redemption(id, &spare, now));
        let (first, second) = tokio::join!(
            device.redeem_device_sign_in(&first),
            approver.redeem_device_sign_in(&second)
        );
        let (first, second) = (first.expect("redeem"), second.expect("redeem"));
        assert!(first.is_some() ^ second.is_some(), "{id}");
        let (live, dead) = if first.is_some() {
            (new, spare)
        } else {
            (spare, new)
        };
        for store in [device, approver] {
            assert!(authenticates(store, &live).await, "{id}");
            assert!(!authenticates(store, &dead).await, "{id}");
            assert_eq!(
                status(store, id, now).await,
                DeviceSignInStatus::Expired,
                "{id}: spent on both nodes"
            );
        }

        // Revoked on the approver's node, it ends on both, and alone.
        approver
            .delete_token(&digest(&live))
            .await
            .expect("revoke the new device");
        for store in [device, approver] {
            assert!(!authenticates(store, &live).await, "{id}");
            assert!(authenticates(store, "token-approver").await, "{id}");
        }
    }
}
