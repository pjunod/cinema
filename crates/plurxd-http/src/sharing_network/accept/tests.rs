use super::*;
use crate::sharing_network::record_tests::{authorize, device, joined, Cluster, KEY_A};

const LOGIN: &str = "owner@example.com";
const SOURCE: &str = "source.tail-x.ts.net";

fn link(code: &str) -> NetworkShare {
    NetworkShare {
        ts_fqdn: SOURCE.into(),
        invite_url: format!("https://login.tailscale.com/admin/invite/{code}"),
    }
}
/// The source's link `code`, answering its first acceptance with `status`.
fn offered(cluster: &Cluster, code: &str, status: u16) -> NetworkShare {
    let share = link(code);
    let mut api = cluster.api.lock().expect("api");
    api.offers
        .insert(share.invite_url.clone(), (status, SOURCE.into()));
    share
}
/// `state` connects with this device of the key's tailnet, owned by `user`.
fn connects(cluster: &Cluster, state: &AppState, host: &str, ip: &str, user: &str) {
    let mut own = device(&format!("4{}", host.len()), host, "tail-a", ip);
    own["user"] = json!(user);
    let mut api = cluster.api.lock().expect("api");
    api.logins.insert(KEY_A, LOGIN);
    api.listings.get_mut(KEY_A).expect("listing").push(own);
    drop(api);
    let setup = crate::sharing_host::SetupStatus {
        tailscale: Some(crate::sharing_host::TailscaleIdentity {
            login_name: None,
            tailnet: None,
            dns_name: format!("{host}.tail-a.ts.net"),
            ipv4: ip.parse().expect("address"),
        }),
        ..Default::default()
    };
    state.sharing.observe_host_setup(setup, None, None);
}
async fn single(user: &str) -> (Cluster, AppState) {
    let cluster = Cluster::new().await;
    let state = cluster.node("single", false);
    connects(&cluster, &state, "mine", "100.64.1.8", user);
    authorize(&state, KEY_A).await.expect("key");
    cluster.calls();
    (cluster, state)
}
async fn outcome(state: &AppState, share: &NetworkShare) -> Outcome {
    let shares = std::slice::from_ref(share);
    let outcomes = accept(state, Uuid::new_v4(), shares).await;
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].ts_fqdn, share.ts_fqdn);
    outcomes[0].outcome
}
fn accepts(cluster: &Cluster) -> usize {
    let calls = cluster.calls();
    calls.iter().filter(|c| c.starts_with("accept")).count()
}

#[tokio::test]
async fn a_saved_key_accepts_the_share_for_its_own_user() {
    // Tailscale does not promise one spelling of a login.
    let (cluster, state) = single("Owner@Example.com").await;
    let share = offered(&cluster, "one", 200);
    assert_eq!(outcome(&state, &share).await, Outcome::Accepted);
    assert_eq!(accepts(&cluster), 1);
}

#[tokio::test]
async fn a_retry_after_a_lost_answer_finds_the_share_already_accepted() {
    let (cluster, state) = single(LOGIN).await;
    // Tailscale accepted it, but its answer never arrived.
    let share = offered(&cluster, "one", 502);
    assert_eq!(outcome(&state, &share).await, Outcome::AlreadyShared);
    assert_eq!(outcome(&state, &share).await, Outcome::AlreadyShared);
}

#[tokio::test]
async fn a_used_or_unknown_link_is_refused() {
    let (cluster, state) = single(LOGIN).await;
    let used = offered(&cluster, "used", 410);
    assert_eq!(outcome(&state, &used).await, Outcome::Refused);
    assert_eq!(outcome(&state, &link("unknown")).await, Outcome::Refused);
}

#[tokio::test]
async fn nothing_is_accepted_unless_the_keys_user_owns_this_servers_device() {
    // The same tailnet, another of its users.
    let (cluster, state) = single("colleague@example.com").await;
    let share = offered(&cluster, "one", 200);
    assert_eq!(outcome(&state, &share).await, Outcome::DifferentAccount);

    // Tailscale does not say whose key it is.
    let (other, unknown) = single(LOGIN).await;
    other.api.lock().expect("api").logins.clear();
    let theirs = offered(&other, "one", 200);
    assert_eq!(
        outcome(&unknown, &theirs).await,
        Outcome::AccountUnconfirmed
    );

    // A tagged device belongs to no user.
    let (third, tagged) = single(LOGIN).await;
    for own in third
        .api
        .lock()
        .expect("api")
        .listings
        .get_mut(KEY_A)
        .expect("listing")
    {
        own["tags"] = json!(["tag:server"]);
    }
    let theirs = offered(&third, "one", 200);
    assert_eq!(outcome(&tagged, &theirs).await, Outcome::AccountUnconfirmed);

    // A device of another tailnet.
    let (fourth, moved) = single(LOGIN).await;
    let share = offered(&fourth, "one", 200);
    let mut setup = moved.sharing.status().host_setup;
    setup.tailscale.as_mut().expect("identity").dns_name = "mine.tail-b.ts.net".into();
    moved.sharing.observe_host_setup(setup, None, None);
    assert_eq!(outcome(&moved, &share).await, Outcome::DifferentAccount);

    for cluster in [&cluster, &other, &third, &fourth] {
        assert_eq!(accepts(cluster), 0);
    }
}

#[tokio::test]
async fn a_missing_key_and_a_refused_key_are_told_apart() {
    let cluster = Cluster::new().await;
    let state = cluster.node("single", false);
    let share = offered(&cluster, "one", 200);
    assert_eq!(outcome(&state, &share).await, Outcome::NotConnected);
    connects(&cluster, &state, "mine", "100.64.1.8", LOGIN);
    assert_eq!(outcome(&state, &share).await, Outcome::NoKey);
    authorize(&state, KEY_A).await.expect("key");
    // The key expired since.
    cluster.api.lock().expect("api").listings.remove(KEY_A);
    assert_eq!(outcome(&state, &share).await, Outcome::KeyRefused);
    assert_eq!(accepts(&cluster), 0);
}

#[tokio::test]
async fn a_link_to_another_device_than_the_invitation_named_is_reported() {
    let (cluster, state) = single(LOGIN).await;
    let share = offered(&cluster, "one", 200);
    cluster
        .api
        .lock()
        .expect("api")
        .offers
        .get_mut(&share.invite_url)
        .expect("offer")
        .1 = "elsewhere.tail-x.ts.net".into();
    assert_eq!(outcome(&state, &share).await, Outcome::UnexpectedDevice);
}

#[tokio::test]
async fn a_member_without_the_key_accepts_through_its_holder() {
    let cluster = Cluster::new().await;
    let holder = cluster.node("accept-a", true);
    let member = cluster.node("accept-b", true);
    connects(&cluster, &member, "member", "100.64.1.9", LOGIN);
    let share = offered(&cluster, "one", 200);
    assert_eq!(outcome(&member, &share).await, Outcome::NoKey);

    authorize(&holder, KEY_A).await.expect("key");
    assert_eq!(outcome(&member, &share).await, Outcome::HolderUnreachable);
    joined(&member, &holder);
    cluster.calls();
    assert_eq!(outcome(&member, &share).await, Outcome::Accepted);
    assert_eq!(accepts(&cluster), 1);
    assert!(!crate::sharing_network::record_tests::keyed(&member));
}

async fn through_holder(names: [&str; 2]) -> (Cluster, AppState) {
    let cluster = Cluster::new().await;
    let holder = cluster.node(names[0], true);
    let member = cluster.node(names[1], true);
    connects(&cluster, &member, "member", "100.64.1.9", LOGIN);
    authorize(&holder, KEY_A).await.expect("key");
    joined(&member, &holder);
    cluster.calls();
    (cluster, member)
}
fn answers(
    member: &AppState,
    answer: fn(&str, crate::sharing::MemberReply) -> Option<crate::sharing::MemberReply>,
) {
    let mut fixture = member.sharing.network_fixture.lock().expect("fixture");
    fixture.member_reply = Some(answer);
}

#[tokio::test]
async fn a_holders_lost_answer_is_unknown_and_never_reported_as_not_accepted() {
    let (cluster, member) = through_holder(["lost-a", "lost-b"]).await;
    answers(&member, |op, reply| (op != "accept").then_some(reply));
    let share = offered(&cluster, "one", 200);
    assert_eq!(outcome(&member, &share).await, Outcome::Unknown);
    assert_eq!(accepts(&cluster), 1);
}

#[tokio::test]
async fn a_holder_that_predates_acceptance_is_named_and_sent_no_links() {
    let (cluster, member) = through_holder(["old-a", "old-b"]).await;
    answers(&member, |op, _| {
        assert_eq!(op, "accept_key");
        let refusal = json!({"code":"sharing_handoff_invalid_request"});
        Some((axum::http::StatusCode::BAD_REQUEST, refusal))
    });
    let share = offered(&cluster, "one", 200);
    assert_eq!(outcome(&member, &share).await, Outcome::HolderOutdated);
    assert_eq!(accepts(&cluster), 0);
}

#[test]
fn a_device_listing_with_null_owner_fields_still_reads() {
    let mut row = device("1", "a", "tail-a", "100.64.1.1");
    row["user"] = Value::Null;
    row["tags"] = Value::Null;
    assert!(serde_json::from_value::<Device>(row).is_ok());
}

#[test]
fn only_a_personal_api_key_names_its_own_id() {
    assert_eq!(
        key_id("tskey-api-kAbC123CNTRL-secret"),
        Some("kAbC123CNTRL")
    );
    for other in [
        "tskey-api-kAbC123CNTRL",
        "tskey-api--secret",
        "tskey-api-k/../x-secret",
        "tskey-client-kAbC-secret",
    ] {
        assert_eq!(key_id(other), None);
    }
}
