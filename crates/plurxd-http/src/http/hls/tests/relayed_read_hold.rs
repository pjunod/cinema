// A relayed read against an owner that has lost quorum. Both members, their
// keys and the membership reads are real, so this is the only fixture where
// the sender's membership cannot be proved while the owner is fenced.
mod relayed_read_hold_tests {
    use super::cached_owner_delivery_tests::{join_learner, JoinedLearner};
    use super::*;
    use futures_util::FutureExt;
    use plurx_core::cluster::membership::MembershipManager;
    use plurx_core::cluster::migration::select_daemon_store_observing;

    /// One signed relay, exactly as the ingress puts it on the wire.
    struct Peer {
        membership: MembershipManager,
        owner: AppState,
        session: String,
    }

    impl Peer {
        fn send(&self, resource: RelayResource) -> tokio::task::JoinHandle<Response> {
            let now = unix_ms();
            let body = serde_json::to_vec(&RelayRequest {
                session_id: self.session.clone(),
                resource,
                // The most a short read may carry: five seconds for the owner
                // and two for clock skew.
                deadline_unix_ms: now + 7_000,
                headers: Default::default(),
            })
            .expect("relay body");
            let auth = self
                .membership
                .sign_internal_peer_request(
                    &self.owner.node_id,
                    now,
                    &uuid::Uuid::new_v4().to_string(),
                    "POST",
                    crate::media_sessions::RELAY_PATH,
                    &body,
                )
                .expect("signed relay");
            let mut headers = HeaderMap::new();
            for (name, value) in [
                ("x-plurx-cluster-node", auth.node_id),
                ("x-plurx-cluster-target", auth.target_node_id),
                ("x-plurx-cluster-time-ms", auth.timestamp_ms.to_string()),
                ("x-plurx-cluster-nonce", auth.nonce),
                ("x-plurx-cluster-signature", auth.signature),
            ] {
                headers.insert(name, value.parse().expect("peer header"));
            }
            tokio::spawn(super::super::super::internal_media_sessions::relay(
                State(self.owner.clone()),
                headers,
                body.into(),
            ))
        }

        fn read(&self) -> tokio::task::JoinHandle<Response> {
            self.send(RelayResource::Status)
        }

        /// A read that is still waiting well after it reached the owner.
        async fn held_read(&self) -> tokio::task::JoinHandle<Response> {
            let read = self.read();
            tokio::time::sleep(Duration::from_millis(1_000)).await;
            if read.is_finished() {
                panic!("answered while fenced: {:?}", answer(read).await);
            }
            read
        }

        async fn fence(&self, ready: bool) {
            self.owner
                .cluster
                .test_fence()
                .validation_set_ready(ready)
                .await;
        }
    }

    async fn set_removed(
        voter: &plurx_core::cluster::migration::SelectedStore,
        node_id: &str,
        removed_at: Option<i64>,
    ) {
        voter
            .local_client()
            .expect("voter client")
            .execute(
                "UPDATE cluster_nodes SET removed_at = $1 WHERE node_id = $2",
                hiqlite::params!(removed_at, node_id.to_owned()),
            )
            .await
            .expect("change the committed roster");
    }

    async fn answer(read: tokio::task::JoinHandle<Response>) -> (StatusCode, String) {
        let response = tokio::time::timeout(Duration::from_secs(15), read)
            .await
            .expect("a relayed read is bounded")
            .expect("relay task");
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("relay body");
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[test]
    fn a_relayed_vod_read_waits_out_the_owners_quorum_loss_before_membership_is_read() {
        let worker = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(4)
                    .thread_stack_size(8 * 1024 * 1024)
                    .enable_all()
                    .build()
                    .expect("relay runtime")
                    .block_on(Box::pin(owner_quorum_loss()));
            })
            .expect("relay thread");
        if let Err(panic) = worker.join() {
            std::panic::resume_unwind(panic);
        }
    }

    /// The voter is the ingress and the learner owns the session: stopping
    /// the only voter takes the owner's quorum away.
    async fn owner_quorum_loss() {
        let voter_root = crate::test_tempdir().expect("voter root");
        let (voter_config, voter_http) = crate::owned_loopback_config(voter_root.path());
        drop(
            plurx_core::store::SqliteStore::open(&voter_root.path().join("plurx.db"))
                .expect("schema"),
        );
        let startup = Arc::new(
            crate::StartupObservationHttp::from_std_listener(voter_http).expect("voter socket"),
        );
        let voter = select_daemon_store_observing(
            &voter_config,
            Some(&crate::cluster::StartupClockAdapter(startup.as_ref())),
        )
        .await
        .expect("voter");
        let ingress = voter.membership_manager();
        let (_app, mut voter_state) = super::super::super::tests::test_app_with_state();
        voter_state.node_id = voter.identity.node_id.clone();
        voter_state.replace_membership(ingress.clone());
        let JoinedLearner {
            selected: learner,
            startup: learner_startup,
            _root: _learner_root,
            raft_id: _,
        } = join_learner(&ingress, &startup, voter_state).await;
        let owner_membership = learner.membership_manager();

        let owner_root = crate::test_tempdir().expect("owner root");
        let session = uuid::Uuid::new_v4().to_string();
        let mut owner =
            HlsDeliveryFixture::publish_without_process(owner_root.path(), "rolling-unused").await;
        install_vod_http_session(&owner, owner_root.path(), &session).await;
        owner.state.node_id = learner.identity.node_id.clone();
        owner.state.replace_membership(owner_membership.clone());
        owner.state.media_sessions = crate::media_sessions::MediaSessionCoordinator::new(
            owner_membership.clone(),
            Arc::clone(&owner.store),
        );
        e1c_route(&owner, &session, &owner.state.node_id).await;
        let outage_owner = tokio::spawn(
            Arc::clone(&owner.state.transcode)
                .serving_fence_loop(owner.state.cluster.test_fence().subscribe()),
        );
        owner.state.transcode.outage_owner_started().await;
        let voter_id = voter.identity.node_id.clone();
        let peer = Peer {
            membership: ingress.clone(),
            owner: owner.state.clone(),
            session,
        };

        let checks = std::panic::AssertUnwindSafe(async {
            ingress.heartbeat().await.expect("ingress heartbeat");
            let (status, body) = answer(peer.read()).await;
            assert_eq!(status, StatusCode::OK, "a healthy relay is served: {body}");

            // A loss shorter than the grace: held, then served. The playlist
            // takes the media route, the status read the other one.
            peer.fence(false).await;
            let playlist = peer.send(RelayResource::Playlist {
                native: None,
                subtitle: None,
                acquisition_start_ms: None,
            });
            let read = peer.held_read().await;
            assert!(!playlist.is_finished(), "a media read waits as well");
            peer.fence(true).await;
            let (status, body) = answer(read).await;
            assert_eq!(status, StatusCode::OK, "served after recovery: {body}");
            let (status, body) = answer(playlist).await;
            assert_eq!(status, StatusCode::OK, "served after recovery: {body}");
            assert!(body.starts_with("#EXTM3U"), "{body}");

            // A sender removed while its read is held is refused, although
            // its signature was good and its nonce fresh on arrival.
            peer.fence(false).await;
            let read = peer.held_read().await;
            set_removed(&voter, &voter_id, Some(unix_ms())).await;
            peer.fence(true).await;
            assert_eq!(answer(read).await.0, StatusCode::UNAUTHORIZED);
            set_removed(&voter, &voter_id, None).await;
            ingress.heartbeat().await.expect("ingress heartbeat");
            let (status, body) = answer(peer.read()).await;
            assert_eq!(status, StatusCode::OK, "a member again: {body}");

            // The only voter stops. Wait until the owner really cannot read
            // the sender's membership: that includes the one-second lease on
            // the proof the healthy read left behind.
            voter.shutdown().await.expect("stop the only voter");
            tokio::time::timeout(Duration::from_secs(20), async {
                while owner_membership
                    .confirm_internal_peer_reader(&voter_id)
                    .await
                    .is_ok()
                {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("membership is unreadable without the voter");
            peer.fence(false).await;
            let read = peer.held_read().await;
            // Authority is back but the membership read still fails. That
            // says nothing about the sender, so the answer is retryable.
            peer.fence(true).await;
            let (status, body) = answer(read).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert!(body.contains("serving_fenced"), "{body}");

            // A loss longer than the grace: held, then refused as fenced.
            tokio::time::sleep(crate::serving_fence::SERVING_FENCE_SESSION_GRACE).await;
            // Writes are not held: a hold would end in the read's 503, and
            // they keep the 401 of a proof that needs quorum on arrival.
            peer.fence(false).await;
            let read = peer.held_read().await;
            for write in [
                RelayResource::Delete,
                RelayResource::PassivePresence {
                    user: "user".into(),
                    player: "player".into(),
                    request: "request".into(),
                },
            ] {
                let (status, body) = answer(peer.send(write)).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
            }
            let (status, body) = answer(read).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert!(body.contains("serving_fenced"), "{body}");
        })
        .catch_unwind()
        .await;

        outage_owner.abort();
        startup.stop_and_drain().await;
        learner_startup.stop_and_drain().await;
        let _ = learner.shutdown().await;
        if let Err(panic) = checks {
            std::panic::resume_unwind(panic);
        }
    }
}
