//! Personal access tokens, API-key edits and the cross-account sign-in list
//! on both backends (Settings → Integrations → Access tokens): a token is a
//! native bearer for its account until revoke, its end date or a password
//! change; it never answers another audience; edits keep the secret out of
//! every list.
use super::*;
use plurx_core::store::access_tokens::{
    ApiKeyUpdate, FingerprintOutcome, NewPersonalAccessToken,
    PERSONAL_ACCESS_TOKENS_PER_ACCOUNT_MAX,
};
use plurx_core::store::delegation::DelegationClient;
use plurx_core::store::{DeleteTokenByPrefixOutcome, TokenAudience, TokenAuthentication};

fn digest(label: &str) -> String {
    plurx_core::auth::hash_token(label)
}

fn pat<'a>(
    token_hash: &'a str,
    user_id: i64,
    name: &'a str,
    expires_at: Option<i64>,
    password_hash: &'a str,
) -> NewPersonalAccessToken<'a> {
    NewPersonalAccessToken {
        token_hash,
        user_id,
        name,
        expires_at,
        password_hash,
    }
}

async fn native_user(store: &Arc<dyn Store>, token_hash: &str) -> Option<i64> {
    match store
        .authenticate_token_for(token_hash, TokenAudience::Native)
        .await
        .expect("authenticate")
    {
        TokenAuthentication::Authenticated(user) => Some(user.id),
        _ => None,
    }
}

#[tokio::test]
async fn personal_access_tokens_authenticate_until_revoked_ended_or_password_changed() {
    for_each_backend(|store, backend| async move {
        let owner = store
            .create_user("pat-owner", "hash-one", true)
            .await
            .expect("owner");
        let other = store
            .create_user("pat-other", "hash-other", false)
            .await
            .expect("other");
        let now = unix_seconds();
        let first = digest("pat-first");
        let second = digest("pat-second");

        // Written only while the verified password is still the account's.
        assert!(!store
            .personal_access_token_create(pat(&first, owner.id, "laptop", None, "stale-hash"))
            .await
            .expect("stale mint"));
        assert!(store
            .personal_access_token_create(pat(
                &first,
                owner.id,
                "laptop",
                Some(now + 3_600),
                "hash-one"
            ))
            .await
            .expect("mint"));
        assert!(store
            .personal_access_token_create(pat(&second, owner.id, "ci", None, "hash-one"))
            .await
            .expect("mint never-ending"));

        // A native bearer for its account, with its current role; never a
        // Jellyfin or handoff credential, and never a row of `tokens`.
        assert_eq!(
            native_user(&store, &first).await,
            Some(owner.id),
            "{backend}"
        );
        for audience in [
            TokenAudience::JellyfinCompatibility,
            TokenAudience::PlaybackHandoff,
        ] {
            assert!(
                matches!(
                    store
                        .authenticate_token_for(&first, audience)
                        .await
                        .expect("auth"),
                    TokenAuthentication::Unknown
                ),
                "{backend}: a personal access token answered {audience:?}"
            );
        }
        assert!(store
            .list_tokens_for_user(owner.id)
            .await
            .expect("devices")
            .is_empty());

        let listed = store
            .personal_access_tokens(Some(owner.id))
            .await
            .expect("list");
        assert_eq!(listed.len(), 2, "{backend}");
        let first_row = listed
            .iter()
            .find(|row| row.name == "laptop")
            .expect("laptop row");
        assert_eq!(first_row.fingerprint, first[..8]);
        assert_eq!(first_row.username, "pat-owner");
        assert!(first_row.is_admin);
        assert_eq!(first_row.expires_at, Some(now + 3_600));
        assert!(
            first_row.last_used_at.is_some(),
            "{backend}: use was recorded"
        );
        assert!(store
            .personal_access_tokens(Some(other.id))
            .await
            .expect("other list")
            .is_empty());
        assert_eq!(
            store.personal_access_tokens(None).await.expect("all").len(),
            2
        );

        // Edits are the owner's, by fingerprint.
        assert_eq!(
            store
                .personal_access_token_update(other.id, &first[..8], Some("x"), None)
                .await
                .expect("foreign edit"),
            FingerprintOutcome::NotFound
        );
        assert_eq!(
            store
                .personal_access_token_update(owner.id, &first[..8], Some("desk"), Some(None))
                .await
                .expect("edit"),
            FingerprintOutcome::Done
        );
        // The end date is enforced.
        assert_eq!(
            store
                .personal_access_token_update(owner.id, &first[..8], None, Some(Some(now - 1)))
                .await
                .expect("end"),
            FingerprintOutcome::Done
        );
        assert_eq!(native_user(&store, &first).await, None, "{backend}: ended");
        // An ended token stays ended: it cannot be re-dated back to life.
        assert_eq!(
            store
                .personal_access_token_update(owner.id, &first[..8], None, Some(Some(now + 3_600)))
                .await
                .expect("revive"),
            FingerprintOutcome::Ended,
            "{backend}"
        );
        assert_eq!(
            native_user(&store, &first).await,
            None,
            "{backend}: still ended"
        );
        let row = store
            .personal_access_tokens(Some(owner.id))
            .await
            .expect("list")
            .into_iter()
            .find(|row| row.fingerprint == first[..8])
            .expect("still listed");
        assert_eq!((row.name.as_str(), row.expires_at), ("desk", Some(now - 1)));

        // A new secret: the old digest stops in the same write.
        let replaced = digest("pat-second-replaced");
        assert_eq!(
            store
                .personal_access_token_replace(
                    owner.id,
                    &second[..8],
                    &replaced,
                    "stale-hash",
                    None
                )
                .await
                .expect("stale replace"),
            FingerprintOutcome::PasswordChanged
        );
        assert_eq!(
            store
                .personal_access_token_replace(owner.id, &second[..8], &replaced, "hash-one", None)
                .await
                .expect("replace"),
            FingerprintOutcome::Done
        );
        assert_eq!(native_user(&store, &second).await, None, "{backend}");
        assert_eq!(native_user(&store, &replaced).await, Some(owner.id));

        // Revoke, scoped to the owner.
        assert_eq!(
            store
                .personal_access_token_delete(other.id, &first[..8], None)
                .await
                .expect("foreign revoke"),
            DeleteTokenByPrefixOutcome::NotFound
        );
        assert_eq!(
            store
                .personal_access_token_delete(owner.id, &first[..8], None)
                .await
                .expect("revoke"),
            DeleteTokenByPrefixOutcome::Deleted
        );

        // A password change, from any node, ends every token the account
        // made: the digest no longer matches.
        assert!(store
            .reset_password_and_revoke_tokens(owner.id, "hash-two", None)
            .await
            .expect("reset"));
        assert_eq!(native_user(&store, &replaced).await, None, "{backend}");
        assert!(store
            .personal_access_tokens(Some(owner.id))
            .await
            .expect("list")
            .is_empty());

        // An account's deletion takes its tokens with it.
        let last = digest("pat-other");
        assert!(store
            .personal_access_token_create(pat(&last, other.id, "phone", None, "hash-other"))
            .await
            .expect("mint other"));
        assert!(store.delete_user(other.id).await.expect("delete user"));
        assert_eq!(native_user(&store, &last).await, None, "{backend}");
        assert!(store
            .personal_access_tokens(None)
            .await
            .expect("all")
            .is_empty());
    })
    .await;
}

#[tokio::test]
async fn personal_access_tokens_are_bounded_per_account() {
    for_each_backend(|store, backend| async move {
        let owner = store
            .create_user("pat-bound", "hash", false)
            .await
            .expect("owner");
        for n in 0..PERSONAL_ACCESS_TOKENS_PER_ACCOUNT_MAX {
            let hash = digest(&format!("pat-bound-{n}"));
            assert!(store
                .personal_access_token_create(pat(&hash, owner.id, "t", None, "hash"))
                .await
                .expect("mint"));
        }
        let hash = digest("pat-bound-over");
        assert!(
            !store
                .personal_access_token_create(pat(&hash, owner.id, "t", None, "hash"))
                .await
                .expect("mint over"),
            "{backend}: the bound did not hold"
        );
        // An ended token no longer counts toward the bound.
        let first = digest("pat-bound-0");
        assert_eq!(
            store
                .personal_access_token_update(
                    owner.id,
                    &first[..8],
                    None,
                    Some(Some(unix_seconds() - 1))
                )
                .await
                .expect("end one"),
            FingerprintOutcome::Done
        );
        assert!(
            store
                .personal_access_token_create(pat(&hash, owner.id, "t", None, "hash"))
                .await
                .expect("mint after one ended"),
            "{backend}: an ended token still counted"
        );
    })
    .await;
}

#[tokio::test]
async fn api_key_edits_keep_the_key_and_enforce_its_end_date() {
    for_each_backend(|store, backend| async move {
        let key = store
            .create_api_key(
                "automation",
                &digest("edit-key"),
                &[scopes::STATUS_READ.to_owned()],
            )
            .await
            .expect("create key");
        assert_eq!(store.api_key_expiry(key.id).await.expect("expiry"), None);
        let update = ApiKeyUpdate {
            name: Some("sonarr".into()),
            scopes: Some(vec![scopes::SCAN_TRIGGER.to_owned()]),
            disabled: Some(true),
            expires_at: Some(Some(12_345)),
            key_hash: Some(digest("edit-key-2")),
        };
        assert!(store.api_key_update(key.id, update).await.expect("update"));
        assert!(store
            .api_key_for_hash(&digest("edit-key"))
            .await
            .expect("old")
            .is_none());
        let edited = store
            .api_key_for_hash(&digest("edit-key-2"))
            .await
            .expect("new")
            .expect("key");
        assert_eq!(edited.id, key.id, "{backend}");
        assert_eq!(edited.name, "sonarr");
        assert_eq!(edited.scopes, vec![scopes::SCAN_TRIGGER.to_owned()]);
        assert!(edited.disabled);
        assert_eq!(
            store.api_key_expiry(key.id).await.expect("expiry"),
            Some(12_345)
        );
        assert_eq!(
            store.api_key_expiries().await.expect("expiries"),
            vec![(key.id, 12_345)]
        );
        // Clearing the end date removes the row; deleting the key would
        // have taken it too.
        let clear = ApiKeyUpdate {
            expires_at: Some(None),
            disabled: Some(false),
            ..ApiKeyUpdate::default()
        };
        assert!(store.api_key_update(key.id, clear).await.expect("clear"));
        assert!(store.api_key_expiries().await.expect("expiries").is_empty());
        // An absent key is a miss; an empty edit is refused outright.
        let rename = |name: &str| ApiKeyUpdate {
            name: Some(name.into()),
            ..ApiKeyUpdate::default()
        };
        assert!(!store
            .api_key_update(key.id + 1_000, rename("absent"))
            .await
            .expect("absent key"));
        assert!(store
            .api_key_update(key.id, ApiKeyUpdate::default())
            .await
            .is_err());
        let dated = ApiKeyUpdate {
            expires_at: Some(Some(99)),
            ..ApiKeyUpdate::default()
        };
        assert!(store.api_key_update(key.id, dated).await.expect("date"));
        assert!(store.delete_api_key(key.id).await.expect("delete"));
        assert!(store.api_key_expiries().await.expect("expiries").is_empty());
    })
    .await;
}

#[tokio::test]
async fn the_sign_in_list_names_every_account_and_kind() {
    for_each_backend(|store, backend| async move {
        let admin = store
            .create_user("signin-admin", "hash-a", true)
            .await
            .expect("admin");
        let viewer = store
            .create_user("signin-viewer", "hash-v", false)
            .await
            .expect("viewer");
        let browser = digest("signin-browser");
        store
            .create_token(&browser, admin.id, Some("Firefox"))
            .await
            .expect("browser");
        let tv = digest("signin-tv");
        store
            .create_token(&tv, viewer.id, Some("Living room"))
            .await
            .expect("tv");
        // Personal access tokens are listed on their own, never as sign-ins.
        let token = digest("signin-pat");
        assert!(store
            .personal_access_token_create(pat(&token, admin.id, "laptop", None, "hash-a"))
            .await
            .expect("pat"));

        let rows = store.sign_ins().await.expect("sign-ins");
        assert_eq!(rows.len(), 2, "{backend}: {rows:?}");
        let browser_row = rows
            .iter()
            .find(|row| row.fingerprint == browser[..8])
            .expect("browser row");
        assert_eq!(browser_row.username, "signin-admin");
        assert!(browser_row.is_admin);
        assert_eq!(browser_row.kind, "sign_in");
        assert_eq!(browser_row.device.as_deref(), Some("Firefox"));
        assert_eq!(browser_row.expires_at, None);
        let tv_row = rows
            .iter()
            .find(|row| row.fingerprint == tv[..8])
            .expect("tv row");
        assert_eq!(tv_row.username, "signin-viewer");
        assert!(!tv_row.is_admin);
        assert!(!rows.iter().any(|row| row.fingerprint == token[..8]));
    })
    .await;
}

#[tokio::test]
async fn app_connections_are_renamed_and_rekeyed_in_place() {
    for_each_backend(|store, backend| async move {
        let client = DelegationClient {
            id: "curator-access-tokens".into(),
            name: "Curator".into(),
            redirect: "https://curator.example/api/v1/auth/cinema/callback".into(),
            generation: 1,
        };
        store
            .delegation_register(client.clone(), digest("client-secret-1"))
            .await
            .expect("register");
        assert_eq!(
            store.delegation_connected_people().await.expect("people"),
            vec![(client.id.clone(), 0)],
            "{backend}"
        );
        assert!(store
            .delegation_rename(&client.id, "Curator (home)")
            .await
            .expect("rename"));
        assert_eq!(
            store
                .delegation_client(&client.id)
                .await
                .expect("client")
                .expect("present")
                .name,
            "Curator (home)"
        );
        assert!(store
            .delegation_replace_secret(&client.id, &digest("client-secret-2"))
            .await
            .expect("rekey"));
        assert!(!store
            .delegation_client_authorized(&client.id, &digest("client-secret-1"))
            .await
            .expect("old secret"));
        assert!(store
            .delegation_client_authorized(&client.id, &digest("client-secret-2"))
            .await
            .expect("new secret"));
        assert!(!store
            .delegation_rename("absent", "x")
            .await
            .expect("absent rename"));
    })
    .await;
}
