//! Device sign-in requests on both backends
//! (`docs/features/DEVICE-SIGN-IN.md`): the caps, one claimant, the claimant's
//! authority over the decision, single redemption into an ordinary login
//! token, expiry and pruning.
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
