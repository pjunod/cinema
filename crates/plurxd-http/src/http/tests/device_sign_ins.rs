//! Device sign-in (`docs/features/DEVICE-SIGN-IN.md`) through the real router.
use super::*;

const ROOT: &str = "/api/v1/auth/device-sign-ins";
const DEVICE: &str = "Living room Apple TV";

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64
}

struct Started {
    id: String,
    code: String,
    secret: String,
}

async fn start(app: &Router) -> Started {
    let (status, body) = call(app, post(ROOT, None, json!({"device": DEVICE}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    started(&body)
}

fn started(body: &Value) -> Started {
    let text = |key: &str| body[key].as_str().expect(key).to_owned();
    Started {
        id: text("id"),
        code: text("code"),
        secret: text("secret"),
    }
}

async fn poll(app: &Router, id: &str, secret: &str) -> (StatusCode, Value) {
    call(
        app,
        post(
            &format!("{ROOT}/{id}/poll"),
            None,
            json!({"secret": secret}),
        ),
    )
    .await
}

async fn claim(app: &Router, bearer: Option<&str>, code: &str) -> (StatusCode, Value) {
    call(
        app,
        post(&format!("{ROOT}/claim"), bearer, json!({"code": code})),
    )
    .await
}

async fn decide(app: &Router, bearer: Option<&str>, id: &str, verb: &str) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method("POST")
        .uri(format!("{ROOT}/{id}/{verb}"));
    if let Some(bearer) = bearer {
        request = request.header("authorization", format!("Bearer {bearer}"));
    }
    call(app, request.body(Body::empty()).expect("decision")).await
}

async fn login(app: &Router, username: &str, device: &str) -> String {
    let (status, body) = call(
        app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username": username, "password": "supersecret", "device": device}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["token"].as_str().expect("token").to_owned()
}

async fn second_user(app: &Router, admin: &str) -> String {
    let (status, body) = call(
        app,
        post(
            "/api/v1/users",
            Some(admin),
            json!({"username": "guest", "password": "supersecret", "is_admin": false}),
        ),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
    login(app, "guest", "guest phone").await
}

/// The same request as a caller at `peer`, with an optional forwarding header.
fn from_peer(mut request: Request<Body>, peer: &str, forwarded_for: Option<&str>) -> Request<Body> {
    let peer: std::net::SocketAddr = peer.parse().expect("peer");
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(peer));
    if let Some(forwarded_for) = forwarded_for {
        request
            .headers_mut()
            .insert("x-forwarded-for", forwarded_for.parse().expect("header"));
    }
    request
}

#[tokio::test]
async fn a_signed_in_device_signs_in_a_new_one_once() {
    let app = test_app();
    setup_admin(&app).await;
    let phone = login(&app, "paul", "phone").await;

    let (status, body) = call(&app, post(ROOT, None, json!({"device": DEVICE}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["expires_in"], 300);
    assert_eq!(body["interval"], 2);
    let request = started(&body);
    assert_eq!(request.code.len(), 9, "{}", request.code);
    assert_eq!(request.code.as_bytes()[4], b'-');
    assert!(plurx_core::auth::normalize_sign_in_code(&request.code).is_some());
    assert!(plurx_core::auth::is_handoff_code(&request.secret));

    let (status, body) = poll(&app, &request.id, &request.secret).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "pending");
    assert!(body["expires_in"]
        .as_i64()
        .is_some_and(|s| (290..=300).contains(&s)));

    // Typed the way people type it.
    let typed = request.code.replace('-', " ").to_lowercase();
    let (status, body) = claim(&app, Some(&phone), &typed).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], request.id);
    assert_eq!(body["device"], DEVICE);
    assert_eq!(body["address"], "127.0.0.1");
    assert_eq!(body["same_network"], true);
    assert!(body["expires_in"].is_i64());

    let (_, body) = poll(&app, &request.id, &request.secret).await;
    assert_eq!(body["status"], "scanned");
    assert!(body.get("token").is_none());

    let (status, _) = decide(&app, Some(&phone), &request.id, "approve").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = decide(&app, Some(&phone), &request.id, "deny").await;
    assert_eq!(status, StatusCode::GONE, "{body}");
    assert_eq!(body["code"], "sign_in_request_gone");

    let (status, body) = poll(&app, &request.id, &request.secret).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "approved");
    assert_eq!(body["user"]["username"], "paul");
    assert!(body["user"].get("password_hash").is_none());
    let television = body["token"].as_str().expect("token").to_owned();
    let (_, body) = poll(&app, &request.id, &request.secret).await;
    assert_eq!(body, json!({"status": "expired"}));

    let (status, body) = call(&app, get("/api/v1/me/devices", Some(&television))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed = body
        .as_array()
        .expect("devices")
        .iter()
        .filter(|row| row["device"] == DEVICE)
        .count();
    assert_eq!(listed, 1, "{body}");

    // Its own session: the approver signing out does not end it.
    let (status, _) = call(&app, post("/api/v1/auth/logout", Some(&phone), json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, get("/api/v1/me", Some(&television))).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn only_the_claiming_sign_in_decides() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let guest = second_user(&app, &admin).await;
    let request = start(&app).await;

    for bearer in [None, Some("nonsense")] {
        assert_eq!(
            claim(&app, bearer, &request.code).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            decide(&app, bearer, &request.id, "approve").await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    // Knowing the id is not enough: nobody has claimed it yet.
    assert_eq!(
        decide(&app, Some(&admin), &request.id, "approve").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        claim(&app, Some(&admin), &request.code).await.0,
        StatusCode::OK
    );
    let (status, body) = claim(&app, Some(&guest), &request.code).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "sign_in_code_unknown");
    for verb in ["approve", "deny"] {
        assert_eq!(
            decide(&app, Some(&guest), &request.id, verb).await.0,
            StatusCode::NOT_FOUND
        );
    }
    let (_, body) = poll(&app, &request.id, &request.secret).await;
    assert_eq!(body["status"], "scanned");

    assert_eq!(
        decide(&app, Some(&admin), &request.id, "deny").await.0,
        StatusCode::NO_CONTENT
    );
    let (_, body) = poll(&app, &request.id, &request.secret).await;
    assert_eq!(body, json!({"status": "denied"}));
    assert_eq!(
        decide(&app, Some(&admin), &request.id, "approve").await.0,
        StatusCode::GONE
    );
}

#[tokio::test]
async fn a_personal_access_token_cannot_sign_in_a_device() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let (status, body) = call(
        &app,
        post(
            "/api/v1/me/access-tokens",
            Some(&admin),
            json!({"name": "script", "password": "supersecret"}),
        ),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
    let personal = body
        .as_object()
        .expect("object")
        .values()
        .filter_map(Value::as_str)
        .find(|value| value.starts_with("plt_"))
        .expect("personal access token")
        .to_owned();
    let request = start(&app).await;
    let (status, body) = claim(&app, Some(&personal), &request.code).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "interactive_sign_in_required");
    assert_eq!(
        claim(&app, Some(&admin), &request.code).await.0,
        StatusCode::OK
    );
    assert_eq!(
        decide(&app, Some(&personal), &request.id, "approve")
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn unknown_requests_and_wrong_secrets_look_the_same() {
    let app = test_app();
    setup_admin(&app).await;
    let request = start(&app).await;
    let other = start(&app).await;
    let expected = poll(&app, "no-such-request", &request.secret).await;
    assert_eq!(expected.0, StatusCode::NOT_FOUND);
    for secret in [other.secret.as_str(), "short", ""] {
        assert_eq!(poll(&app, &request.id, secret).await, expected);
    }
}

#[tokio::test]
async fn expiry_and_the_approvers_sign_out_end_a_request() {
    let (app, state, fixture) = test_app_with_fixture_store();
    let admin = setup_admin(&app).await;
    let phone = login(&app, "paul", "phone").await;

    let orphan = start(&app).await;
    assert_eq!(
        claim(&app, Some(&phone), &orphan.code).await.0,
        StatusCode::OK
    );
    assert_eq!(
        decide(&app, Some(&phone), &orphan.id, "approve").await.0,
        StatusCode::NO_CONTENT
    );
    let (status, _) = call(&app, post("/api/v1/auth/logout", Some(&phone), json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = poll(&app, &orphan.id, &orphan.secret).await;
    assert_eq!(body, json!({"status": "expired"}));

    let late = start(&app).await;
    assert_eq!(
        claim(&app, Some(&admin), &late.code).await.0,
        StatusCode::OK
    );
    fixture
        .fixture_expire_device_sign_in(&late.id, now_secs() - 1)
        .await
        .expect("expire");
    let (_, body) = poll(&app, &late.id, &late.secret).await;
    assert_eq!(body, json!({"status": "expired"}));
    assert_eq!(
        decide(&app, Some(&admin), &late.id, "approve").await.0,
        StatusCode::GONE
    );
    assert_eq!(
        claim(&app, Some(&admin), &late.code).await.0,
        StatusCode::NOT_FOUND
    );

    fixture
        .fixture_expire_device_sign_in(&late.id, now_secs() - 24 * 60 * 60)
        .await
        .expect("age");
    super::super::device_sign_ins::prune(&state).await;
    assert_eq!(
        poll(&app, &late.id, &late.secret).await.0,
        StatusCode::NOT_FOUND
    );
    // Only just ended: it still answers `expired`.
    assert_eq!(
        poll(&app, &orphan.id, &orphan.secret).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn wrong_codes_are_limited_per_account() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let guest = second_user(&app, &admin).await;
    let request = start(&app).await;
    // Right codes are free, malformed and unknown ones are not.
    for _ in 0..7 {
        assert_eq!(
            claim(&app, Some(&admin), &request.code).await.0,
            StatusCode::OK
        );
    }
    for code in ["2222-2222", "nope", "", "2222-2223", "2222-2224"] {
        let (status, body) = claim(&app, Some(&admin), code).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{code}: {body}");
        assert_eq!(body["code"], "sign_in_code_unknown");
    }
    let response = app
        .clone()
        .oneshot(post(
            &format!("{ROOT}/claim"),
            Some(&admin),
            json!({"code": request.code}),
        ))
        .await
        .expect("throttled claim");
    let (response, body) = response.into_parts();
    assert_eq!(response.status, StatusCode::TOO_MANY_REQUESTS);
    let retry_after: u64 = response.headers[header::RETRY_AFTER]
        .to_str()
        .expect("retry-after")
        .parse()
        .expect("seconds");
    assert!((1..=600).contains(&retry_after), "{retry_after}");
    let body = body.collect().await.expect("body");
    let body: Value = serde_json::from_slice(&body.to_bytes()).expect("JSON");
    assert_eq!(body["code"], "sign_in_code_backoff");
    // Another account is not held back, and it is still held by the first.
    assert_eq!(
        claim(&app, Some(&guest), &request.code).await.0,
        StatusCode::NOT_FOUND
    );
    // The limit is on looking codes up, not on answering one already open.
    assert_eq!(
        decide(&app, Some(&admin), &request.id, "approve").await.0,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn starts_are_bounded_in_number_label_and_body() {
    let app = test_app();
    setup_admin(&app).await;
    let (status, _) = call(&app, post(ROOT, None, json!({"device": "d".repeat(257)}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for path in ["", "/claim", "/x/poll", "/x/claim", "/x/approve", "/x/deny"] {
        let (status, _) = call(
            &app,
            post(
                &format!("{ROOT}{path}"),
                None,
                json!({"device": "d".repeat(9 * 1024), "secret": "s", "code": "c"}),
            ),
        )
        .await;
        // Bearer routes refuse the missing bearer before reading a body.
        let expected = if matches!(path, "" | "/x/poll") {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::UNAUTHORIZED
        };
        assert_eq!(status, expected, "{path}");
    }
    let from = |peer: &str| from_peer(post(ROOT, None, json!({})), peer, None);
    for _ in 0..5 {
        let (status, body) = call(&app, from("192.168.1.40:5000")).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let (status, body) = call(&app, from("192.168.1.40:5001")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["code"], "sign_in_requests_busy");
    // The same host on a dual-stack listener is the same address.
    let (status, _) = call(&app, from("[::ffff:192.168.1.40]:5000")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let (status, _) = call(&app, from("192.168.1.41:5000")).await;
    assert_eq!(status, StatusCode::CREATED);
    // One IPv6 host has a whole /64 to call from.
    for index in 0..5 {
        let (status, _) = call(&app, from(&format!("[2001:db8:1:2::{index}]:5000"))).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let (status, _) = call(&app, from("[2001:db8:1:2:9::1]:5000")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // Everyone behind an unlisted proxy shares its address.
    for _ in 0..64 {
        let request = from_peer(post(ROOT, None, json!({})), "172.17.0.1:1", Some("8.8.8.8"));
        assert_eq!(call(&app, request).await.0, StatusCode::CREATED);
    }
    let request = from_peer(post(ROOT, None, json!({})), "172.17.0.1:1", Some("8.8.4.4"));
    assert_eq!(call(&app, request).await.0, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn same_network_is_only_claimed_for_addresses_that_show_it() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    for (device, forwarded, approver, same_network) in [
        ("192.168.1.40:1", None, "10.0.0.7:1", true),
        ("203.0.113.9:1", None, "203.0.113.9:2", true),
        ("203.0.113.9:1", None, "192.168.1.7:1", false),
        ("192.168.1.40:1", None, "203.0.113.9:1", false),
        // A proxy on this machine that adds no header.
        ("127.0.0.1:1", None, "192.168.1.7:1", false),
        ("127.0.0.1:1", None, "127.0.0.1:2", true),
        // Through a proxy this server does not trust: 172.17.0.1 is the
        // proxy, and the device could be anywhere.
        ("172.17.0.1:1", Some("203.0.113.9"), "192.168.1.7:1", false),
    ] {
        let (status, body) = call(
            &app,
            from_peer(post(ROOT, None, json!({})), device, forwarded),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let request = started(&body);
        let (status, body) = call(
            &app,
            from_peer(
                post(
                    &format!("{ROOT}/claim"),
                    Some(&admin),
                    json!({"code": request.code}),
                ),
                approver,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["device"], Value::Null);
        assert_eq!(
            body["address"],
            device.rsplit_once(':').expect("host and port").0
        );
        assert_eq!(body["same_network"], same_network, "{device} {approver}");
    }
}

const TELEVISION: &str = "192.168.1.40:5000";
const PHONE: &str = "192.168.1.7:6000";

/// Start a request that asks for the nearby prompt, as a caller at `peer`.
async fn start_nearby(app: &Router, peer: &str) -> Value {
    let request = post(ROOT, None, json!({"device": DEVICE, "nearby": true}));
    let (status, body) = call(app, from_peer(request, peer, None)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body
}

async fn nearby(app: &Router, bearer: &str, peer: &str, forwarded: Option<&str>) -> Value {
    let request = get(&format!("{ROOT}/nearby"), Some(bearer));
    let (status, body) = call(app, from_peer(request, peer, forwarded)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn pick(
    app: &Router,
    bearer: &str,
    peer: &str,
    id: &str,
    number: i64,
) -> (StatusCode, Value) {
    let request = post(
        &format!("{ROOT}/{id}/claim"),
        Some(bearer),
        json!({"number": number}),
    );
    call(app, from_peer(request, peer, None)).await
}

fn number(body: &Value) -> i64 {
    body["match"].as_i64().expect("match number")
}

fn wrong_number(body: &Value) -> i64 {
    10 + (number(body) - 10 + 1) % 90
}

#[tokio::test]
async fn a_match_number_comes_only_to_a_direct_caller_on_a_home_network() {
    let app = test_app();
    setup_admin(&app).await;
    for (peer, forwarded, eligible) in [
        ("192.168.1.40:1", None, true),
        ("[::ffff:10.1.2.3]:1", None, true),
        ("[fd12:3456:789a:1::40]:1", None, true),
        ("[fe80::40]:1", None, false),
        ("[fd7a:115c:a1e0::1]:1", None, false),
        ("127.0.0.1:1", None, false),
        ("[::1]:1", None, false),
        ("100.64.0.9:1", None, false),
        ("169.254.9.9:1", None, false),
        ("203.0.113.9:1", None, false),
        ("[2001:db8:1:2::1]:1", None, false),
        ("172.17.0.1:1", Some("192.168.1.40"), false),
    ] {
        let request = post(ROOT, None, json!({"nearby": true}));
        let (status, body) = call(&app, from_peer(request, peer, forwarded)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body.get("match").is_some(), eligible, "{peer}: {body}");
        if eligible {
            assert!((10..=99).contains(&number(&body)), "{body}");
        }
    }
    // Only when asked for.
    for asked in [json!({}), json!({"nearby": false})] {
        let (status, body) = call(&app, from_peer(post(ROOT, None, asked), PHONE, None)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert!(body.get("match").is_none(), "{body}");
    }
}

#[tokio::test]
async fn nearby_requests_are_listed_only_on_their_own_subnet() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let started = start_nearby(&app, TELEVISION).await;
    // Not offered: this one did not ask.
    let (status, _) = call(
        &app,
        from_peer(post(ROOT, None, json!({})), "192.168.1.41:1", None),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let body = nearby(&app, &admin, PHONE, None).await;
    assert_eq!(body["poll_after"], 10);
    let listed = body["requests"].as_array().expect("requests");
    assert_eq!(listed.len(), 1, "{body}");
    let entry = listed[0].as_object().expect("entry");
    // Exactly these fields: in particular, no address.
    let mut fields: Vec<_> = entry.keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(fields, ["choices", "device", "expires_in", "id"]);
    assert_eq!(entry["id"], started["id"]);
    assert_eq!(entry["device"], DEVICE);
    assert!(entry["expires_in"]
        .as_i64()
        .is_some_and(|s| (290..=300).contains(&s)));
    let choices: Vec<i64> = entry["choices"]
        .as_array()
        .expect("choices")
        .iter()
        .map(|choice| choice.as_i64().expect("number"))
        .collect();
    assert_eq!(choices.len(), 3);
    assert!(choices.windows(2).all(|pair| pair[0] < pair[1]), "{body}");
    assert!(choices.contains(&number(&started)), "{body}");
    assert_eq!(
        nearby(&app, &admin, PHONE, None).await["requests"][0]["choices"],
        entry["choices"],
        "the choices do not change between looks"
    );

    // Promptable callers with nothing to be shown keep asking; the rest stop.
    let none = |poll_after: Value| json!({"requests": [], "poll_after": poll_after});
    for peer in [
        "192.168.1.40:9",
        "[::ffff:192.168.1.40]:9",
        "192.168.2.7:1",
        "10.0.0.7:1",
        "[fd12::7]:1",
    ] {
        assert_eq!(
            nearby(&app, &admin, peer, None).await,
            none(json!(10)),
            "{peer}"
        );
    }
    for (peer, forwarded) in [
        ("127.0.0.1:1", None),
        ("100.64.0.9:1", None),
        ("203.0.113.9:1", None),
        ("[2001:db8:1:2::1]:1", None),
        ("192.168.1.2:1", Some("192.168.1.7")),
    ] {
        assert_eq!(
            nearby(&app, &admin, peer, forwarded).await,
            none(Value::Null),
            "{peer}"
        );
    }

    // Three at most, the oldest first.
    let mut expected = vec![started["id"].clone()];
    for host in 42..46 {
        let body = start_nearby(&app, &format!("192.168.1.{host}:1")).await;
        expected.push(body["id"].clone());
    }
    let body = nearby(&app, &admin, PHONE, None).await;
    let ids: Vec<_> = body["requests"]
        .as_array()
        .expect("requests")
        .iter()
        .map(|entry| entry["id"].clone())
        .collect();
    assert_eq!(ids, expected[..3]);
}

#[tokio::test]
async fn nearby_routes_need_an_interactive_sign_in() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let started = start_nearby(&app, TELEVISION).await;
    let id = started["id"].as_str().expect("id");
    let list = format!("{ROOT}/nearby");
    let (status, _) = call(&app, from_peer(get(&list, None), PHONE, None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = pick(&app, "nonsense", PHONE, id, number(&started)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = call(
        &app,
        post(
            "/api/v1/me/access-tokens",
            Some(&admin),
            json!({"name": "script", "password": "supersecret"}),
        ),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
    let personal = body
        .as_object()
        .expect("object")
        .values()
        .filter_map(Value::as_str)
        .find(|value| value.starts_with("plt_"))
        .expect("personal access token")
        .to_owned();
    let (status, body) = call(&app, from_peer(get(&list, Some(&personal)), PHONE, None)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "interactive_sign_in_required");
    let (status, body) = pick(&app, &personal, PHONE, id, number(&started)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn the_right_number_claims_like_the_code_does() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let guest = second_user(&app, &admin).await;
    let body = start_nearby(&app, TELEVISION).await;
    let request = started(&body);
    let right = number(&body);

    let (status, claimed) = pick(&app, &admin, PHONE, &request.id, right).await;
    assert_eq!(status, StatusCode::OK, "{claimed}");
    // The same answer a claim by code gives the same sign-in.
    let by_code = post(
        &format!("{ROOT}/claim"),
        Some(&admin),
        json!({"code": request.code}),
    );
    let (status, mut again) = call(&app, from_peer(by_code, PHONE, None)).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    again["expires_in"] = claimed["expires_in"].clone();
    assert_eq!(claimed, again);
    assert_eq!(claimed["address"], "192.168.1.40");
    assert_eq!(claimed["same_network"], true);

    // Its answer may have been lost, so the same sign-in may pick again.
    let (status, mut again) = pick(&app, &admin, PHONE, &request.id, right).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    again["expires_in"] = claimed["expires_in"].clone();
    assert_eq!(claimed, again);

    // Claimed: off the list, and not for anyone else to pick.
    assert_eq!(
        nearby(&app, &guest, PHONE, None).await["requests"],
        json!([])
    );
    let (status, body) = pick(&app, &guest, PHONE, &request.id, right).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "sign_in_request_gone");

    let (_, body) = poll(&app, &request.id, &request.secret).await;
    assert_eq!(body["status"], "scanned");
    assert_eq!(
        decide(&app, Some(&admin), &request.id, "approve").await.0,
        StatusCode::NO_CONTENT
    );
    let (status, body) = pick(&app, &admin, PHONE, &request.id, right).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "already answered: {body}");
    let (_, body) = poll(&app, &request.id, &request.secret).await;
    assert_eq!(body["status"], "approved");
}

#[tokio::test]
async fn a_wrong_number_closes_the_prompt_and_leaves_the_code() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let guest = second_user(&app, &admin).await;
    let body = start_nearby(&app, TELEVISION).await;
    let request = started(&body);

    let (status, refused) = pick(&app, &admin, PHONE, &request.id, wrong_number(&body)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "sign_in_match_wrong");
    // For everyone, and for the right number too.
    for bearer in [&admin, &guest] {
        assert_eq!(
            nearby(&app, bearer, PHONE, None).await["requests"],
            json!([])
        );
        let (status, body) = pick(&app, bearer, PHONE, &request.id, number(&body)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["code"], "sign_in_request_gone");
    }
    let (_, waiting) = poll(&app, &request.id, &request.secret).await;
    assert_eq!(waiting["status"], "pending");
    let (status, body) = claim(&app, Some(&admin), &request.code).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn a_number_is_refused_where_the_request_is_not_offered() {
    let (app, _state, fixture) = test_app_with_fixture_store();
    let admin = setup_admin(&app).await;
    let body = start_nearby(&app, TELEVISION).await;
    let request = started(&body);
    // More tries than the throttle allows wrong numbers: these are not counted.
    for peer in [
        "192.168.2.7:1",
        "10.0.0.7:1",
        "192.168.1.40:9",
        "127.0.0.1:1",
        "100.64.0.9:1",
        "203.0.113.9:1",
    ] {
        for number in [number(&body), wrong_number(&body)] {
            let (status, refused) = pick(&app, &admin, peer, &request.id, number).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{peer}: {refused}");
            assert_eq!(refused["code"], "sign_in_request_gone");
        }
    }
    let relayed = post(
        &format!("{ROOT}/{}/claim", request.id),
        Some(&admin),
        json!({"number": number(&body)}),
    );
    let (status, _) = call(
        &app,
        from_peer(relayed, "192.168.1.2:1", Some("192.168.1.7")),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = pick(&app, &admin, PHONE, "no-such-request", 47).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // A request that did not opt in has no number to pick.
    let (_, quiet) = call(
        &app,
        from_peer(post(ROOT, None, json!({})), "192.168.1.41:1", None),
    )
    .await;
    let quiet = quiet["id"].as_str().expect("id").to_owned();
    let (status, _) = pick(&app, &admin, PHONE, &quiet, 47).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // None of that closed it, but its deadline does.
    let listed = nearby(&app, &admin, PHONE, None).await;
    assert_eq!(listed["requests"][0]["id"], request.id, "{listed}");
    fixture
        .fixture_expire_device_sign_in(&request.id, now_secs() - 1)
        .await
        .expect("expire");
    assert_eq!(
        nearby(&app, &admin, PHONE, None).await["requests"],
        json!([])
    );
    let (status, refused) = pick(&app, &admin, PHONE, &request.id, number(&body)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
    assert_eq!(refused["code"], "sign_in_request_gone");
}

#[tokio::test]
async fn wrong_numbers_and_wrong_codes_share_one_limit() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let guest = second_user(&app, &admin).await;
    for host in 50..53 {
        let body = start_nearby(&app, &format!("192.168.1.{host}:1")).await;
        let id = body["id"].as_str().expect("id");
        let (status, body) = pick(&app, &admin, PHONE, id, wrong_number(&body)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
    }
    for code in ["2222-2222", "2222-2223"] {
        assert_eq!(
            claim(&app, Some(&admin), code).await.0,
            StatusCode::NOT_FOUND
        );
    }
    let body = start_nearby(&app, TELEVISION).await;
    let request = started(&body);
    let (status, held) = pick(&app, &admin, PHONE, &request.id, number(&body)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{held}");
    assert_eq!(held["code"], "sign_in_code_backoff");
    let (status, held) = claim(&app, Some(&admin), &request.code).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{held}");
    // The held pick closed nothing: another account may still make it.
    let (status, body) = pick(&app, &guest, PHONE, &request.id, number(&body)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn a_server_on_a_wider_subnet_prompts_across_it() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let body = start_nearby(&app, "192.168.20.10:1").await;
    let id = body["id"].as_str().expect("id");
    let phone = "192.168.21.20:1";
    assert_eq!(
        nearby(&app, &admin, phone, None).await,
        json!({"requests": [], "poll_after": 10})
    );
    let (status, _) = pick(&app, &admin, phone, id, number(&body)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    super::super::device_sign_ins::TEST_NETWORKS
        .set(vec!["192.168.20.0/23".parse().expect("network")]);
    let listed = nearby(&app, &admin, phone, None).await;
    assert_eq!(listed["requests"][0]["id"], id, "{listed}");
    let (status, claimed) = pick(&app, &admin, phone, id, number(&body)).await;
    assert_eq!(status, StatusCode::OK, "{claimed}");
}
