//! Registered by the main-owned store_contract.rs seam. These are real Store
//! scenarios, not pure SQL-string assertions. Do not execute before final review.
use super::*;
use plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED;
use plurx_core::store::adaptive_resource_attempts::*;
use uuid::Uuid;

#[path = "contract_adversarial.rs"]
mod adversarial;

#[path = "restart_tests.rs"]
mod restart;

#[cfg(feature = "hiqlite-contract-tests")]
#[path = "outage_contract_tests.rs"]
mod outage;

/// Adaptive replicated contracts need the actual owning membership lifecycle,
/// not the raw application-only three-voter bootstrap used by other contracts.
#[cfg(feature = "hiqlite-contract-tests")]
async fn with_adaptive_cluster<F>(body: F)
where
    F: for<'a> FnOnce(
            &'a source_contract::SourceContractCluster,
        ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'a>>
        + Send
        + 'static,
{
    tokio::task::spawn_blocking(move || {
        startup_observer::run_plural_fixture("adaptive-store-three-voter", move || async move {
            let _case = HIQLITE_CASE.lock().await;
            // This initializer retains all three selected owners and drains
            // them after the body. Source installation remains uncalled.
            source_contract::with_cluster(body).await;
        });
    })
    .await
    .expect("owned adaptive replicated fixture thread");
}

async fn for_each_adaptive_backend<F, Fut>(mut contract: F)
where
    F: FnMut(Arc<dyn Store>, &'static str) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    for fixture in sqlite_fixtures() {
        contract(Arc::clone(&fixture.store), fixture.name).await;
    }
    #[cfg(feature = "hiqlite-contract-tests")]
    with_adaptive_cluster(move |cluster| {
        Box::pin(async move {
            let store = cluster.open_store().await;
            contract(Arc::new(store), "hiqlite-3-voter").await;
        })
    })
    .await;
}

async fn for_each_adaptive_strandable_backend<F, Fut>(contract: F)
where
    F: FnMut(Arc<dyn Store>, &'static str, Arc<StrandedFieldOrder>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    for_each_adaptive_strandable_backend_with_source(false, contract).await;
}

async fn for_each_adaptive_strandable_backend_with_source<F, Fut>(
    install_source: bool,
    mut contract: F,
) where
    F: FnMut(Arc<dyn Store>, &'static str, Arc<StrandedFieldOrder>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    #[cfg(not(feature = "hiqlite-contract-tests"))]
    let _ = install_source;
    let directory = tempfile::tempdir().expect("strandable SQLite directory");
    let path = directory.path().join("plurx.db");
    let store = SqliteStore::open(&path).expect("strandable SQLite store");
    contract(
        Arc::new(store),
        "file",
        Arc::new(StrandedFieldOrder::Sqlite(path)),
    )
    .await;
    #[cfg(feature = "hiqlite-contract-tests")]
    with_adaptive_cluster(move |cluster| {
        Box::pin(async move {
            if install_source {
                cluster.install_source().await;
            }
            let store = cluster.open_store().await;
            contract(
                Arc::new(store),
                "hiqlite-3-voter",
                Arc::new(StrandedFieldOrder::Hiqlite(cluster.client())),
            )
            .await;
        })
    })
    .await;
}

async fn activate_ordinary(
    store: &dyn Store,
    activation: &MediaSessionActivation,
) -> MediaSessionRoute {
    store
        .activate_media_session(activation)
        .await
        .expect("ordinary activation")
        .expect("original activation accepted");
    store
        .settle_media_session_activation(
            activation,
            plurx_core::domain::MediaSessionActivationSettlement::Confirm {
                publication_ready_at_ms: 0,
            },
            activation.now_ms,
        )
        .await
        .expect("confirm original ordinary activation")
        .expect("same activated route")
}

struct AttemptFixture {
    claim: AttemptClaim,
}

impl AttemptFixture {
    async fn new(store: &dyn Store) -> Self {
        Self::new_with_deadline(store, 20_000).await
    }

    async fn new_with_deadline(store: &dyn Store, original_deadline_ms: i64) -> Self {
        assert_eq!(
            store.adaptive_attempt_schema().await.expect("authority"),
            AttemptSchemaReadiness::Ready
        );
        let id = Uuid::new_v4();
        let user = store
            .create_user(
                &format!("attempt-{id}"),
                "synthetic-unused-password-hash",
                false,
            )
            .await
            .expect("local user");
        let key = RequestKey {
            request_id: format!("adaptive-{id}"),
            request_incarnation_id: Uuid::new_v4(),
        };
        let binding = RequestBinding {
            version: 1,
            key: key.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            request_fingerprint: "a".repeat(64),
            playback_id: Uuid::new_v4().to_string(),
            recovery_epoch: Uuid::new_v4(),
            planning_generation: 7,
            planning_source_digest: "b".repeat(64),
            source_scope: None,
            settings_digest: "c".repeat(64),
            intent_digest: "d".repeat(64),
            original_deadline_ms,
            expected_predecessor_incarnation_id: None,
            expected_predecessor_owner_epoch: None,
            expected_desired_revision: None,
        };
        assert!(matches!(
            store
                .claim_media_session_request(
                    &binding.principal,
                    &key.request_id,
                    &binding.request_fingerprint,
                    &binding.playback_id,
                    &key.request_incarnation_id.to_string(),
                    10_000,
                    binding.original_deadline_ms
                )
                .await
                .expect("root claim"),
            MediaSessionRequestClaim::Acquired { .. }
        ));
        let key = AttemptKey {
            request: key,
            attempt_id: Uuid::new_v4(),
            route_incarnation_id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            worker_node_id: format!("worker-{id}"),
            owner_epoch: 1,
            ordinal: 1,
        };
        Self {
            claim: AttemptClaim {
                context: MutationContext {
                    operation_id: Uuid::new_v4(),
                    expected_request_sequence: 0,
                    expected_attempt_sequence: 0,
                    now_ms: 10_001,
                },
                binding,
                key,
                worker_instance_id: Uuid::new_v4(),
                serving_generation: u64::MAX,
                domains: vec![format!("processing:{id}")],
            },
        }
    }

    fn prepared(&self, status: &RequestStatus) -> PreparedAttempt {
        let attempt = status
            .attempts
            .iter()
            .find(|a| a.key == self.claim.key)
            .expect("exact attempt");
        PreparedAttempt {
            context: MutationContext {
                operation_id: Uuid::new_v4(),
                expected_request_sequence: status.sequence,
                expected_attempt_sequence: attempt.sequence,
                now_ms: 10_002,
            },
            binding: self.claim.binding.clone(),
            key: self.claim.key.clone(),
            worker: WorkerBinding {
                node_id: self.claim.key.worker_node_id.clone(),
                worker_instance_id: self.claim.worker_instance_id,
                serving_generation: self.claim.serving_generation,
                planning_generation: self.claim.binding.planning_generation,
                planning_source_digest: self.claim.binding.planning_source_digest.clone(),
                selected_recipe_digest: "e".repeat(64),
                prepared_handle_digest: "f".repeat(64),
                held_source_version: None,
                output_digest: "0".repeat(64),
                prepared_expires_at_ms: 19_999,
            },
        }
    }

    fn second(&self, status: &RequestStatus, overlap: bool) -> AttemptClaim {
        let mut claim = self.claim.clone();
        claim.context.operation_id = Uuid::new_v4();
        claim.context.expected_request_sequence = status.sequence;
        claim.key.attempt_id = Uuid::new_v4();
        claim.key.route_incarnation_id = Uuid::new_v4();
        claim.key.session_id = Uuid::new_v4();
        claim.key.worker_node_id = Uuid::new_v4().to_string();
        claim.key.ordinal = status.next_ordinal;
        claim.key.owner_epoch = i64::from(claim.key.ordinal);
        claim.worker_instance_id = Uuid::new_v4();
        if !overlap {
            claim.domains = vec![format!("processing:{}", claim.key.worker_node_id)];
        }
        claim
    }
}

fn applied(result: AttemptMutation) -> RequestStatus {
    match result {
        AttemptMutation::Applied(status) => status,
        other => panic!("expected actual durable transition, got {other:?}"),
    }
}

#[tokio::test]
async fn provisional_route_precedes_spawn_and_is_never_serveable() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let status = applied(
            store
                .claim_adaptive_attempt(&fixture.claim)
                .await
                .expect("commit before spawn"),
        );
        assert_eq!(status.attempts[0].phase, AttemptPhase::Provisional);
        assert_eq!(status.attempts[0].serving_generation, u64::MAX);
        let route = store
            .media_session_route_by_incarnation(&fixture.claim.key.route_incarnation_id.to_string())
            .await
            .expect("route")
            .expect("provisional row");
        assert_eq!(route.state, "starting");
        assert_eq!(route.owner_epoch, 1);
        assert_eq!(
            route.publication_ready_at_ms,
            MEDIA_SESSION_PUBLICATION_BLOCKED
        );
        assert!(store
            .media_session_route_for_playback(
                &fixture.claim.binding.principal,
                &fixture.claim.binding.playback_id
            )
            .await
            .expect("pointer")
            .is_none());
        assert!(matches!(
            store
                .claim_adaptive_attempt(&fixture.claim)
                .await
                .expect("exact retry"),
            AttemptMutation::Replay(_)
        ));
        let mut changed = fixture.claim.clone();
        changed.serving_generation = 1;
        assert_eq!(
            store
                .claim_adaptive_attempt(&changed)
                .await
                .expect("conflicting retry"),
            AttemptMutation::Refused(AttemptRefusal::Conflict)
        );
    })
    .await;
}

#[tokio::test]
async fn duplicate_prepare_reuses_exact_worker_custody() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let status = applied(
            store
                .claim_adaptive_attempt(&fixture.claim)
                .await
                .expect("claim"),
        );
        let prepared = fixture.prepared(&status);
        let sealed = applied(
            store
                .record_adaptive_prepared(&prepared)
                .await
                .expect("seal"),
        );
        assert_eq!(sealed.attempts.len(), 1);
        assert_eq!(sealed.attempts[0].worker.as_ref(), Some(&prepared.worker));
        assert!(matches!(
            store
                .record_adaptive_prepared(&prepared)
                .await
                .expect("replay"),
            AttemptMutation::Replay(_)
        ));
        let mut changed = prepared.clone();
        changed.worker.output_digest = "1".repeat(64);
        assert_eq!(
            store
                .record_adaptive_prepared(&changed)
                .await
                .expect("mismatch"),
            AttemptMutation::Refused(AttemptRefusal::Conflict)
        );
    })
    .await;
}

#[tokio::test]
async fn two_attempts_have_one_winner_and_no_partial_activation() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let first = applied(
            store
                .claim_adaptive_attempt(&fixture.claim)
                .await
                .expect("first"),
        );
        assert_eq!(
            store
                .claim_adaptive_attempt(&fixture.second(&first, true))
                .await
                .expect("overlap"),
            AttemptMutation::Refused(AttemptRefusal::Bound)
        );
        let second = fixture.second(&first, false);
        let two = applied(
            store
                .claim_adaptive_attempt(&second)
                .await
                .expect("independent admitted domains"),
        );
        assert_eq!(
            store
                .claim_adaptive_attempt(&fixture.second(&two, false))
                .await
                .expect("third unresolved"),
            AttemptMutation::Refused(AttemptRefusal::Bound)
        );
        let prepared = fixture.prepared(&two);
        let sealed = applied(
            store
                .record_adaptive_prepared(&prepared)
                .await
                .expect("prepared"),
        );
        let selection = WinnerSelection {
            context: MutationContext {
                operation_id: Uuid::new_v4(),
                expected_request_sequence: sealed.sequence,
                expected_attempt_sequence: sealed.attempts[0].sequence,
                now_ms: 10_003,
            },
            binding: prepared.binding,
            key: prepared.key,
            worker: prepared.worker,
        };
        let won = applied(
            store
                .select_adaptive_winner(&selection)
                .await
                .expect("one winner"),
        );
        assert_eq!(won.winner_attempt_id, Some(fixture.claim.key.attempt_id));
        assert_eq!(won.attempts[1].phase, AttemptPhase::Losing);
        assert_eq!(
            store
                .select_adaptive_winner(&selection)
                .await
                .expect("exact Winner retry"),
            AttemptMutation::Replay(won.clone())
        );
        let mut changed = selection.clone();
        changed.context.now_ms += 1;
        assert_eq!(
            store
                .select_adaptive_winner(&changed)
                .await
                .expect("conflicting Winner operation"),
            AttemptMutation::Refused(AttemptRefusal::Conflict)
        );
        assert!(store
            .media_session_route_for_playback(
                &fixture.claim.binding.principal,
                &fixture.claim.binding.playback_id
            )
            .await
            .expect("still no pointer")
            .is_none());
        let inventory = store
            .unclosed_adaptive_attempts(&AttemptInventoryQuery {
                worker_node_id: second.key.worker_node_id,
                after_attempt_id: None,
                limit: 1,
            })
            .await
            .expect("losing cleanup debt");
        assert_eq!(inventory.entries.len(), 1);
        assert_eq!(inventory.entries[0].attempt.phase, AttemptPhase::Losing);
    })
    .await;
}

#[tokio::test]
async fn original_deadline_and_three_worker_bound_survive_retries_and_restart() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let original = applied(
            store
                .claim_adaptive_attempt(&fixture.claim)
                .await
                .expect("durable original"),
        );
        let mut late = fixture.claim.clone();
        late.context.operation_id = Uuid::new_v4();
        late.context.now_ms = 20_001;
        assert_eq!(
            store.claim_adaptive_attempt(&late).await.expect("late"),
            AttemptMutation::Refused(AttemptRefusal::Expired)
        );
        let mut extended = fixture.claim.clone();
        extended.context.operation_id = Uuid::new_v4();
        extended.binding.original_deadline_ms = 30_000;
        assert_eq!(
            store
                .claim_adaptive_attempt(&extended)
                .await
                .expect("immutable deadline"),
            AttemptMutation::Refused(AttemptRefusal::Conflict)
        );
        assert_eq!(
            store
                .adaptive_request_status(
                    &fixture.claim.binding.key,
                    &fixture.claim.binding.principal
                )
                .await
                .expect("fresh authoritative reader"),
            Some(original)
        );
        let mut fourth = fixture.claim.clone();
        fourth.key.ordinal = 4;
        fourth.key.owner_epoch = 4;
        assert!(store.claim_adaptive_attempt(&fourth).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn drain_includes_every_unclosed_attempt() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let initial = applied(
            store
                .claim_adaptive_attempt(&fixture.claim)
                .await
                .expect("claim"),
        );
        let fence = AttemptFence {
            context: MutationContext {
                operation_id: Uuid::new_v4(),
                expected_request_sequence: initial.sequence,
                expected_attempt_sequence: initial.attempts[0].sequence,
                now_ms: 30_000,
            },
            binding: fixture.claim.binding.clone(),
            key: fixture.claim.key.clone(),
            cancel_request: true,
        };
        let cleanup = applied(
            store
                .fence_adaptive_attempt(&fence)
                .await
                .expect("expiry retains debt"),
        );
        assert_eq!(cleanup.attempts[0].phase, AttemptPhase::Cleanup);
        assert_eq!(cleanup.disposition, RequestDisposition::Cancelled);
        let page = store
            .unclosed_adaptive_attempts(&AttemptInventoryQuery {
                worker_node_id: fixture.claim.key.worker_node_id.clone(),
                after_attempt_id: None,
                limit: 128,
            })
            .await
            .expect("all age-independent obligations");
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].attempt.phase, AttemptPhase::Cleanup);
        assert!(matches!(
            store
                .fence_adaptive_attempt(&fence)
                .await
                .expect("exact cleanup retry"),
            AttemptMutation::Replay(_)
        ));
    })
    .await;
}

#[tokio::test]
async fn closed_cleanup_requires_exact_worker_and_prior_fence_then_replays() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let claimed = applied(
            store
                .claim_adaptive_attempt(&fixture.claim)
                .await
                .expect("claim"),
        );
        let prepared = fixture.prepared(&claimed);
        let sealed = applied(
            store
                .record_adaptive_prepared(&prepared)
                .await
                .expect("prepared"),
        );
        let selected = applied(
            store
                .select_adaptive_winner(&WinnerSelection {
                    context: MutationContext {
                        operation_id: Uuid::new_v4(),
                        expected_request_sequence: sealed.sequence,
                        expected_attempt_sequence: sealed.attempts[0].sequence,
                        now_ms: 10_003,
                    },
                    binding: prepared.binding.clone(),
                    key: prepared.key.clone(),
                    worker: prepared.worker.clone(),
                })
                .await
                .expect("selected winner"),
        );
        let fence = AttemptFence {
            context: MutationContext {
                operation_id: Uuid::new_v4(),
                expected_request_sequence: selected.sequence,
                expected_attempt_sequence: selected.attempts[0].sequence,
                now_ms: 20_001,
            },
            binding: fixture.claim.binding.clone(),
            key: fixture.claim.key.clone(),
            cancel_request: true,
        };
        let held = applied(store.fence_adaptive_attempt(&fence).await.expect("fence"));
        let mut close = AttemptClose {
            context: MutationContext {
                operation_id: Uuid::new_v4(),
                expected_request_sequence: held.sequence,
                expected_attempt_sequence: held.attempts[0].sequence,
                now_ms: 20_002,
            },
            binding: fixture.claim.binding.clone(),
            key: fixture.claim.key.clone(),
            worker_instance_id: fixture.claim.worker_instance_id,
            serving_generation: fixture.claim.serving_generation,
            cleanup_operation_id: fence.context.operation_id,
        };
        let original = close.clone();
        close.worker_instance_id = Uuid::new_v4();
        assert_eq!(
            store
                .close_adaptive_attempt(&close)
                .await
                .expect("wrong worker"),
            AttemptMutation::Refused(AttemptRefusal::StaleBinding)
        );
        close = original.clone();
        close.cleanup_operation_id = Uuid::new_v4();
        assert_eq!(
            store
                .close_adaptive_attempt(&close)
                .await
                .expect("wrong fence"),
            AttemptMutation::Refused(AttemptRefusal::StaleBinding)
        );
        close = original.clone();
        close.context.operation_id = fence.context.operation_id;
        assert_eq!(
            store
                .close_adaptive_attempt(&close)
                .await
                .expect("old action UUID collision"),
            AttemptMutation::Refused(AttemptRefusal::Conflict)
        );
        let closed = applied(
            store
                .close_adaptive_attempt(&original)
                .await
                .expect("logical close"),
        );
        assert_eq!(closed.attempts[0].phase, AttemptPhase::Closed);
        assert_eq!(closed.disposition, RequestDisposition::Cancelled);
        assert!(matches!(
            store
                .close_adaptive_attempt(&original)
                .await
                .expect("same operation"),
            AttemptMutation::Replay(_)
        ));
        let mut future_claim = fixture.second(&closed, false);
        future_claim.context.operation_id = original.context.operation_id;
        assert_eq!(
            store
                .claim_adaptive_attempt(&future_claim)
                .await
                .expect("new action UUID collision"),
            AttemptMutation::Refused(AttemptRefusal::Conflict)
        );
        let inventory = store
            .unclosed_adaptive_attempts(&AttemptInventoryQuery {
                worker_node_id: fixture.claim.key.worker_node_id.clone(),
                after_attempt_id: None,
                limit: 128,
            })
            .await
            .expect("closed excluded");
        assert!(inventory.entries.is_empty());
    })
    .await;
}

#[tokio::test]
async fn adopted_winner_does_not_block_exact_losing_worker_close() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let first = applied(
            store
                .claim_adaptive_attempt(&fixture.claim)
                .await
                .expect("first"),
        );
        let second = fixture.second(&first, false);
        let two = applied(store.claim_adaptive_attempt(&second).await.expect("second"));
        let mut prepared = fixture.prepared(&two);
        prepared.worker.selected_recipe_digest = selected_recipe_digest("{}").expect("recipe");
        let sealed = applied(
            store
                .record_adaptive_prepared(&prepared)
                .await
                .expect("prepared"),
        );
        let selection = WinnerSelection {
            context: MutationContext {
                operation_id: Uuid::new_v4(),
                expected_request_sequence: sealed.sequence,
                expected_attempt_sequence: sealed.attempts[0].sequence,
                now_ms: 10_003,
            },
            binding: prepared.binding.clone(),
            key: prepared.key.clone(),
            worker: prepared.worker.clone(),
        };
        let won = applied(
            store
                .select_adaptive_winner(&selection)
                .await
                .expect("winner"),
        );
        let adoption = adoption_from_won(prepared, won, "{}");
        assert!(matches!(
            store.adopt_adaptive_winner(&adoption).await.expect("adopt"),
            AttemptAdoption::Applied(_)
        ));
        let adopted = store
            .adaptive_request_status(&fixture.claim.binding.key, &fixture.claim.binding.principal)
            .await
            .expect("status")
            .expect("request");
        assert_eq!(adopted.disposition, RequestDisposition::Adopted);
        let losing = adopted
            .attempts
            .iter()
            .find(|attempt| attempt.key == second.key)
            .expect("loser");
        assert_eq!(losing.phase, AttemptPhase::Losing);
        let close = AttemptClose {
            context: MutationContext {
                operation_id: Uuid::new_v4(),
                expected_request_sequence: adopted.sequence,
                expected_attempt_sequence: losing.sequence,
                now_ms: 10_005,
            },
            binding: second.binding.clone(),
            key: second.key.clone(),
            worker_instance_id: second.worker_instance_id,
            serving_generation: second.serving_generation,
            cleanup_operation_id: selection.context.operation_id,
        };
        let closed = applied(
            store
                .close_adaptive_attempt(&close)
                .await
                .expect("loser close"),
        );
        assert_eq!(closed.disposition, RequestDisposition::Adopted);
        assert_eq!(closed.winner_attempt_id, Some(fixture.claim.key.attempt_id));
        assert_eq!(closed.attempts[1].phase, AttemptPhase::Closed);
        let mut forbidden = close;
        forbidden.context.operation_id = Uuid::new_v4();
        forbidden.context.expected_request_sequence = closed.sequence;
        forbidden.context.expected_attempt_sequence = closed.attempts[0].sequence;
        forbidden.key = fixture.claim.key.clone();
        forbidden.worker_instance_id = fixture.claim.worker_instance_id;
        forbidden.serving_generation = fixture.claim.serving_generation;
        forbidden.cleanup_operation_id = closed.attempts[0].last_operation_id;
        assert_eq!(
            store
                .close_adaptive_attempt(&forbidden)
                .await
                .expect("winner stays active"),
            AttemptMutation::Refused(AttemptRefusal::WinnerLost)
        );
    })
    .await;
}

#[tokio::test]
async fn adopted_terminal_settlement_keeps_live_winner_and_replays_its_exact_close() {
    for_each_adaptive_backend(|store, backend| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let adoption = ready_adoption(store.as_ref(), &fixture).await;
        assert_adopt_publishes_once_worker_publishes(store.as_ref(), backend, &adoption).await;
        let binding = &adoption.binding;
        let status = store
            .adaptive_request_status(&binding.key, &binding.principal)
            .await
            .expect("adopted request read")
            .expect("adopted request");
        let winner = &status.attempts[0];
        let close = AdoptedAttemptClose {
            context: MutationContext {
                operation_id: Uuid::new_v4(),
                expected_request_sequence: status.sequence,
                expected_attempt_sequence: winner.sequence,
                now_ms: 20_100,
            },
            binding: adoption.binding.clone(),
            key: adoption.key.clone(),
            worker: adoption.worker.clone(),
            adoption_operation_id: adoption.context.operation_id,
        };
        assert_eq!(
            store
                .close_adopted_adaptive_attempt(&close)
                .await
                .expect("active route"),
            AttemptMutation::Refused(AttemptRefusal::StaleBinding),
        );
        let query = AttemptInventoryQuery {
            worker_node_id: close.key.worker_node_id.clone(),
            after_attempt_id: None,
            limit: 8,
        };
        let inventory = store
            .unclosed_adaptive_attempts(&query)
            .await
            .expect("worker inventory");
        assert_eq!(inventory.entries.len(), 1);
        assert_eq!(inventory.entries[0].attempt, *winner);

        let route = store
            .media_session_route_by_incarnation(&adoption.activation.incarnation_id)
            .await
            .expect("exact route read")
            .expect("exact route");
        let ended = store
            .end_media_session_if_owner(&plurx_core::domain::MediaSessionEnd {
                incarnation_id: route.incarnation_id,
                session_id: route.session_id,
                expected_owner_node_id: route.owner_node_id,
                expected_owner_epoch: route.owner_epoch,
                expected_lease_expires_at_ms: route.lease_expires_at_ms,
                terminal_reason: "deleted".into(),
                now_ms: 20_099,
            })
            .await
            .expect("record original durable End")
            .expect("same ended route");
        assert_eq!(ended.state, "ended");
        let mut successor = adoption.activation.clone();
        successor.incarnation_id = Uuid::new_v4().to_string();
        successor.session_id = Uuid::new_v4().to_string();
        successor.request_id = None;
        successor.owner_node_id = "successor-worker".into();
        successor.now_ms = 20_099;
        successor.lease_expires_at_ms = 25_000;
        successor.publication_ready_at_ms = MEDIA_SESSION_PUBLICATION_BLOCKED;
        successor.response_json =
            serde_json::json!({"session_id": &successor.session_id}).to_string();
        let successor_route = activate_ordinary(store.as_ref(), &successor).await;
        let mut wrong = close.clone();
        wrong.worker.worker_instance_id = Uuid::new_v4();
        assert_eq!(
            store
                .close_adopted_adaptive_attempt(&wrong)
                .await
                .expect("wrong worker"),
            AttemptMutation::Refused(AttemptRefusal::StaleBinding),
        );
        let mut wrong = close.clone();
        wrong.adoption_operation_id = Uuid::new_v4();
        assert_eq!(
            store
                .close_adopted_adaptive_attempt(&wrong)
                .await
                .expect("wrong Adopt UUID"),
            AttemptMutation::Refused(AttemptRefusal::StaleBinding),
        );
        let ordinary = AttemptClose {
            context: close.context.clone(),
            binding: close.binding.clone(),
            key: close.key.clone(),
            worker_instance_id: close.worker.worker_instance_id,
            serving_generation: close.worker.serving_generation,
            cleanup_operation_id: close.adoption_operation_id,
        };
        assert_eq!(
            store
                .close_adaptive_attempt(&ordinary)
                .await
                .expect("ordinary Close"),
            AttemptMutation::Refused(AttemptRefusal::WinnerLost),
        );

        let closed = applied(
            store
                .close_adopted_adaptive_attempt(&close)
                .await
                .expect("exact terminal Close"),
        );
        closed
            .validate()
            .expect("closed winner remains a valid adoption history");
        assert_eq!(closed.winner_attempt_id, status.winner_attempt_id);
        assert_eq!(closed.disposition, RequestDisposition::Adopted);
        assert_eq!(closed.sequence, status.sequence + 1);
        assert_eq!(closed.attempts[0].sequence, winner.sequence + 1);
        assert_eq!(closed.attempts[0].phase, AttemptPhase::Closed);
        assert_eq!(
            closed.attempts[0].last_operation_id,
            close.context.operation_id
        );
        let current = store
            .media_session_route_for_playback(&binding.principal, &binding.playback_id)
            .await
            .expect("current route after old terminal")
            .expect("successor still current");
        assert_eq!(current, successor_route);
        assert!(store
            .unclosed_adaptive_attempts(&query)
            .await
            .expect("fresh inventory")
            .entries
            .is_empty());
        assert_eq!(
            store
                .close_adopted_adaptive_attempt(&close)
                .await
                .expect("same terminal replay"),
            AttemptMutation::Replay(closed),
        );
        assert_eq!(
            store
                .close_adaptive_attempt(&ordinary)
                .await
                .expect("history action payload collision"),
            AttemptMutation::Refused(AttemptRefusal::Conflict),
        );
    })
    .await;
}

/// What every voter compares before it uses the ledger, byte for byte.
#[cfg(feature = "hiqlite-contract-tests")]
async fn adaptive_schema(client: &hiqlite::Client) -> Vec<String> {
    super::session_principals::text_rows(
        client,
        "SELECT name||char(10)||sql AS value FROM sqlite_master WHERE sql IS NOT NULL AND (name GLOB 'media_resource_*' OR tbl_name GLOB 'media_resource_*') ORDER BY name".into(),
    )
    .await
}

#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test]
async fn account_retirement_rejects_active_adaptive_work_and_keeps_closed_receipts() {
    with_adaptive_cluster(|cluster| {
        Box::pin(async move {
            cluster.install_source().await;
            let store = cluster.open_store().await;
            let fixture = AttemptFixture::new(&store).await;
            let adoption = ready_adoption(&store, &fixture).await;
            assert_adopt_publishes_once_worker_publishes(&store, "hiqlite-3-voter", &adoption)
                .await;
            let binding = &adoption.binding;
            let user = binding.principal.local_user_id().expect("local owner");
            let committed = adaptive_schema(&cluster.client()).await;
            assert!(
                !store
                    .delete_user_preserving_admin(user, None)
                    .await
                    .expect("refuse, not fail"),
                "a running playback keeps its account"
            );
            assert!(store.user_exists(user).await.expect("account survived"));
            let status = store
                .adaptive_request_status(&binding.key, &binding.principal)
                .await
                .expect("read still-owned request")
                .expect("retained request");
            let route = store
                .media_session_route_by_incarnation(&adoption.activation.incarnation_id)
                .await
                .expect("read still-owned route")
                .expect("retained route");
            assert_eq!(route.state, "active");
            assert_eq!(status.attempts[0].phase, AttemptPhase::Winner);
            store
                .end_media_session_if_owner(&plurx_core::domain::MediaSessionEnd {
                    incarnation_id: route.incarnation_id,
                    session_id: route.session_id,
                    expected_owner_node_id: route.owner_node_id,
                    expected_owner_epoch: route.owner_epoch,
                    expected_lease_expires_at_ms: route.lease_expires_at_ms,
                    terminal_reason: "deleted".into(),
                    now_ms: 20_099,
                })
                .await
                .expect("commit exact end")
                .expect("end retained route");
            let close = AdoptedAttemptClose {
                context: MutationContext {
                    operation_id: Uuid::new_v4(),
                    expected_request_sequence: status.sequence,
                    expected_attempt_sequence: status.attempts[0].sequence,
                    now_ms: 20_100,
                },
                binding: binding.clone(),
                key: adoption.key.clone(),
                worker: adoption.worker.clone(),
                adoption_operation_id: adoption.context.operation_id,
            };
            assert!(
                !store.delete_user(user).await.expect("refuse, not fail"),
                "an ended playback keeps its account until the worker released it"
            );
            assert!(store
                .user_has_open_adaptive_playback(user)
                .await
                .expect("the refusal's reason"));
            let closed = applied(
                store
                    .close_adopted_adaptive_attempt(&close)
                    .await
                    .expect("close worker"),
            );
            assert!(!store
                .user_has_open_adaptive_playback(user)
                .await
                .expect("nothing open"));
            assert!(
                cluster
                    .client()
                    .execute("DELETE FROM users WHERE id=$1", hiqlite::params!(user))
                    .await
                    .is_err(),
                "an older voter's plain deletion still runs into the fences"
            );
            assert!(store
                .delete_user_preserving_admin(user, None)
                .await
                .expect("retire owner"));
            assert!(!store.user_exists(user).await.expect("account removed"));
            assert_eq!(
                adaptive_schema(&cluster.client()).await,
                committed,
                "every fence is back exactly as an older voter expects it"
            );
            assert_eq!(
                store.adaptive_attempt_schema().await.expect("readiness"),
                AttemptSchemaReadiness::Ready
            );
            let replacement = store
                .create_user("replacement", "synthetic-unused-password-hash", false)
                .await
                .expect("replacement account");
            assert!(replacement.id > user);
            let replacement_principal =
                plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                    user_id: replacement.id,
                };
            assert!(store
                .adaptive_request_status(&binding.key, &replacement_principal)
                .await
                .expect("no inherited history")
                .is_none());
            let root = store
                .media_session_request_progress(&binding.principal, &binding.key.request_id)
                .await
                .expect("read retired root")
                .expect("native history");
            assert_eq!(root.state, "failed");
            assert_eq!(root.claim_expires_at_ms, 0);
            assert_eq!(
                store
                    .adaptive_request_status(&binding.key, &binding.principal)
                    .await
                    .expect("read guarded ledger"),
                Some(closed)
            );
        })
    })
    .await;
}

/// After its owner is gone, lease maintenance ends an adopted route. The row
/// then closes whether or not the End's terminal projection has completed, and
/// even days later: retention keeps the route and lease that an attempt names.
/// The schema's `lease_update` and `route_update` triggers refuse a takeover,
/// so the route never has another owner.
#[tokio::test]
async fn an_adopted_attempt_closes_after_maintenance_ends_its_route() {
    for_each_adaptive_backend(|store, backend| async move {
        for key in [
            plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED,
            plurx_core::store::keys::CLUSTER_SESSION_TAKEOVER_ENABLED,
        ] {
            store.put_setting(key, "true").await.expect("takeover on");
        }
        for projected in [false, true] {
            let fixture = AttemptFixture::new(store.as_ref()).await;
            let adoption = ready_adoption(store.as_ref(), &fixture).await;
            assert_adopt_publishes_once_worker_publishes(store.as_ref(), backend, &adoption).await;
            let binding = &adoption.binding;
            let route_id = &adoption.activation.incarnation_id;
            let status = store
                .adaptive_request_status(&binding.key, &binding.principal)
                .await
                .expect("adopted request read")
                .expect("adopted request");
            let row = status.attempts[0].clone();
            // Everything here comes from the durable row, as it does when the
            // original owner no longer exists.
            let close = |now_ms: i64| AdoptedAttemptClose {
                context: MutationContext {
                    operation_id: Uuid::new_v4(),
                    expected_request_sequence: status.sequence,
                    expected_attempt_sequence: row.sequence,
                    now_ms,
                },
                binding: status.binding.clone(),
                key: row.key.clone(),
                worker: row.worker.clone().expect("adopted worker"),
                adoption_operation_id: row.last_operation_id,
            };
            let refused = AttemptMutation::Refused(AttemptRefusal::StaleBinding);

            let expired = adoption.activation.lease_expires_at_ms + 1;
            let takeover = store
                .claim_media_session_takeover(&plurx_core::domain::MediaSessionTakeover {
                    incarnation_id: route_id.clone(),
                    expected_owner_node_id: row.key.worker_node_id.clone(),
                    expected_owner_epoch: row.key.owner_epoch,
                    next_owner_node_id: "another-worker".into(),
                    now_ms: expired,
                    lease_expires_at_ms: expired + 10_000,
                })
                .await;
            // Every condition of the takeover itself holds. Only the trigger
            // excludes the route, so the answer is its error, not `Ok(None)`.
            let takeover = takeover.expect_err("an adopted route keeps its owner");
            assert!(
                takeover
                    .to_string()
                    .contains("adaptive resource writer fenced"),
                "{backend}: {takeover}"
            );
            store
                .maintain_media_sessions(expired)
                .await
                .expect("maintenance inside the recovery window");
            let route = store
                .media_session_route_by_incarnation(route_id)
                .await
                .expect("route read")
                .expect("route");
            assert_eq!(route.state, "active", "{backend}");
            assert_eq!(route.owner_node_id, row.key.worker_node_id, "{backend}");
            assert_eq!(route.owner_epoch, row.key.owner_epoch, "{backend}");
            assert_eq!(
                store
                    .close_adopted_adaptive_attempt(&close(expired))
                    .await
                    .expect("expired but not ended"),
                refused
            );

            let ended = expired + 60_000;
            store
                .maintain_media_sessions(ended)
                .await
                .expect("maintenance after the recovery window");
            if projected {
                store
                    .complete_media_session_terminal_projection(
                        route_id,
                        &row.key.worker_node_id,
                        row.key.owner_epoch,
                        plurx_core::domain::MediaSessionProjectionCompletion::PredecessorAcknowledged,
                        ended,
                    )
                    .await
                    .expect("terminal projection")
                    .expect("ended route");
            }
            let route = store
                .media_session_route_by_incarnation(route_id)
                .await
                .expect("route read")
                .expect("route");
            assert_eq!(route.state, "ended", "{backend}");
            assert_eq!(
                route.publication_ready_at_ms,
                if projected {
                    0
                } else {
                    MEDIA_SESSION_PUBLICATION_BLOCKED
                }
            );
            let mut other_route = close(ended);
            other_route.key.route_incarnation_id = Uuid::new_v4();
            let mut newer_owner = close(ended);
            newer_owner.key.owner_epoch += 1;
            for wrong in [other_route, newer_owner] {
                assert!(
                    !matches!(
                        store.close_adopted_adaptive_attempt(&wrong).await,
                        Ok(AttemptMutation::Applied(_) | AttemptMutation::Replay(_))
                    ),
                    "{backend}: only the adopted route under its own epoch"
                );
            }

            // An ordinary route shows that both passes reach retention.
            let mut ordinary = adoption.activation.clone();
            ordinary.incarnation_id = Uuid::new_v4().to_string();
            ordinary.session_id = Uuid::new_v4().to_string();
            ordinary.request_id = None;
            ordinary.now_ms = ended;
            ordinary.lease_expires_at_ms = ended + 1;
            ordinary.response_json =
                serde_json::json!({"session_id": &ordinary.session_id}).to_string();
            activate_ordinary(store.as_ref(), &ordinary).await;
            let day = 24 * 60 * 60 * 1_000 + 1;
            for pass in [ended + day, ended + 2 * day] {
                store
                    .maintain_media_sessions(pass)
                    .await
                    .expect("maintenance after retention");
            }
            assert!(
                store
                    .media_session_route_by_incarnation(&ordinary.incarnation_id)
                    .await
                    .expect("ordinary route read")
                    .is_none(),
                "{backend}: retention deleted the ordinary route"
            );
            assert_eq!(
                store
                    .media_session_route_by_incarnation(route_id)
                    .await
                    .expect("route read"),
                Some(route),
                "{backend}: retention kept the route that the attempt names"
            );

            // An ended route whose job lease is still live closes nothing yet.
            // Maintenance settles that lease too.
            let days_later = ended + 2 * day;
            extend_ended_job_lease(store.as_ref(), &row.key, expired - 1, days_later + 1).await;
            assert_eq!(
                store
                    .close_adopted_adaptive_attempt(&close(days_later))
                    .await
                    .expect("live job lease"),
                refused
            );
            store
                .maintain_media_sessions(days_later)
                .await
                .expect("maintenance of the job lease");
            let closed = applied(
                store
                    .close_adopted_adaptive_attempt(&close(days_later))
                    .await
                    .expect("Close for the owner that is gone"),
            );
            assert_eq!(closed.attempts[0].phase, AttemptPhase::Closed);
            assert_eq!(closed.disposition, RequestDisposition::Adopted);
        }
    })
    .await;
}

/// The restarted worker reads the actual clock, and so does its maintenance.
/// Its Close may use that clock or the End's, whichever is later.
///
/// A job lease that another node's faster clock settled after the End is not
/// expired at that time yet. The Close waits until the worker's own clock has
/// passed it, so clock difference only delays the row.
#[tokio::test]
async fn an_adopted_attempt_of_a_crashed_worker_closes_on_the_actual_clock() {
    fn actual_ms() -> i64 {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after 1970");
        i64::try_from(since.as_millis()).expect("clock in range")
    }
    for_each_adaptive_backend(|store, backend| async move {
        // How far the maintaining node's clock is ahead of the worker's.
        for ahead in [0, 600_000] {
            let fixture = AttemptFixture::new(store.as_ref()).await;
            let adoption = ready_adoption(store.as_ref(), &fixture).await;
            assert_adopt_publishes_once_worker_publishes(store.as_ref(), backend, &adoption).await;
            let binding = &adoption.binding;
            let route_id = &adoption.activation.incarnation_id;
            let status = store
                .adaptive_request_status(&binding.key, &binding.principal)
                .await
                .expect("adopted request read")
                .expect("adopted request");
            let row = status.attempts[0].clone();
            let close = |now_ms: i64| AdoptedAttemptClose {
                context: MutationContext {
                    operation_id: Uuid::new_v4(),
                    expected_request_sequence: status.sequence,
                    expected_attempt_sequence: row.sequence,
                    now_ms,
                },
                binding: status.binding.clone(),
                key: row.key.clone(),
                worker: row.worker.clone().expect("adopted worker"),
                adoption_operation_id: row.last_operation_id,
            };
            let refused = AttemptMutation::Refused(AttemptRefusal::StaleBinding);

            store
                .maintain_media_sessions(actual_ms() + ahead)
                .await
                .expect("maintenance ends the route");
            let route = store
                .media_session_route_by_incarnation(route_id)
                .await
                .expect("route read")
                .expect("route");
            assert_eq!(route.state, "ended", "{backend}");
            let worker_ms = || actual_ms().max(row.updated_at_ms).max(route.updated_at_ms);

            let lease_end = adoption.activation.lease_expires_at_ms;
            let live_until = actual_ms() + 1_200_000;
            extend_ended_job_lease(store.as_ref(), &row.key, lease_end, live_until).await;
            assert_eq!(
                store
                    .close_adopted_adaptive_attempt(&close(worker_ms()))
                    .await
                    .expect("live job lease"),
                refused,
                "{backend}"
            );
            // Strictly later than the End, as the next run always is.
            let settled = (actual_ms() + ahead).max(route.updated_at_ms + 1);
            store
                .maintain_media_sessions(settled)
                .await
                .expect("maintenance settles the job lease");
            if ahead > 0 {
                assert_eq!(
                    store
                        .close_adopted_adaptive_attempt(&close(worker_ms()))
                        .await
                        .expect("job lease settled in the worker's future"),
                    refused,
                    "{backend}"
                );
            }
            let closed = applied(
                store
                    .close_adopted_adaptive_attempt(&close(worker_ms().max(settled)))
                    .await
                    .expect("Close once the worker's clock has passed the lease"),
            );
            assert_eq!(closed.attempts[0].phase, AttemptPhase::Closed, "{backend}");
        }
    })
    .await;
}

async fn extend_ended_job_lease(store: &dyn Store, key: &AttemptKey, from: i64, until: i64) {
    for revision in 1..=16 {
        let lease = plurx_core::cluster::coordination::Lease {
            resource: format!("session:{}", key.route_incarnation_id),
            owner_node_id: key.worker_node_id.clone(),
            fence: u64::try_from(key.owner_epoch).expect("epoch"),
            revision,
            expires_at_unix_ms: from,
        };
        let renewed = store.renew_lease(&lease, from - 1, until).await;
        if renewed.expect("job lease renewal").is_some() {
            return;
        }
    }
    panic!("the ended route's job lease was not found");
}

#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test]
async fn adopted_terminal_cleanup_transition_is_atomic_and_lost_reply_replays() {
    use plurx_core::store::adaptive_resource_attempts::validation::{self, TransactionFault};
    with_adaptive_cluster(|cluster| {
        Box::pin(async move {
            let store = cluster.open_store().await;
            let fixture = AttemptFixture::new(&store).await;
            let adoption = ready_adoption(&store, &fixture).await;
            assert_adopt_publishes_once_worker_publishes(&store, "hiqlite-3-voter", &adoption)
                .await;
            let binding = &adoption.binding;
            let status = store
                .adaptive_request_status(&binding.key, &binding.principal)
                .await
                .expect("known Adopt")
                .expect("request");
            let route = store
                .media_session_route_by_incarnation(&adoption.activation.incarnation_id)
                .await
                .expect("original route read")
                .expect("original route");
            store
                .end_media_session_if_owner(&plurx_core::domain::MediaSessionEnd {
                    incarnation_id: route.incarnation_id,
                    session_id: route.session_id,
                    expected_owner_node_id: route.owner_node_id,
                    expected_owner_epoch: route.owner_epoch,
                    expected_lease_expires_at_ms: route.lease_expires_at_ms,
                    terminal_reason: "deleted".into(),
                    now_ms: 20_099,
                })
                .await
                .expect("durable End")
                .expect("same ended route");
            let close = AdoptedAttemptClose {
                context: MutationContext {
                    operation_id: Uuid::new_v4(),
                    expected_request_sequence: status.sequence,
                    expected_attempt_sequence: status.attempts[0].sequence,
                    now_ms: 20_100,
                },
                binding: adoption.binding.clone(),
                key: adoption.key,
                worker: adoption.worker,
                adoption_operation_id: adoption.context.operation_id,
            };
            assert!(validation::close_adopted_hiqlite(
                &store,
                &close,
                TransactionFault::FinalAssertion
            )
            .await
            .is_err());
            assert_eq!(
                store
                    .adaptive_request_status(&binding.key, &binding.principal)
                    .await
                    .expect("no half-closed replay"),
                Some(status)
            );
            assert!(validation::close_adopted_hiqlite(
                &store,
                &close,
                TransactionFault::LostAcknowledgement
            )
            .await
            .is_err());
            let replay = store
                .close_adopted_adaptive_attempt(&close)
                .await
                .expect("exact terminal replay");
            let AttemptMutation::Replay(replayed) = replay else {
                panic!("expected replay: {replay:?}")
            };
            assert_eq!(replayed.attempts[0].phase, AttemptPhase::Closed);
            assert_eq!(
                replayed.attempts[0].last_operation_id,
                close.context.operation_id
            );
        })
    })
    .await;
}

async fn ready_adoption(store: &dyn Store, fixture: &AttemptFixture) -> AdaptiveAdoption {
    ready_adoption_recipe(store, fixture, "{}").await
}

async fn ready_adoption_recipe(
    store: &dyn Store,
    fixture: &AttemptFixture,
    recipe: &str,
) -> AdaptiveAdoption {
    let claimed = applied(
        store
            .claim_adaptive_attempt(&fixture.claim)
            .await
            .expect("provisional"),
    );
    let mut prepared = fixture.prepared(&claimed);
    prepared.worker.selected_recipe_digest =
        selected_recipe_digest(recipe).expect("bounded canonical recipe");
    let sealed = applied(
        store
            .record_adaptive_prepared(&prepared)
            .await
            .expect("prepare"),
    );
    let selection = WinnerSelection {
        context: MutationContext {
            operation_id: Uuid::new_v4(),
            expected_request_sequence: sealed.sequence,
            expected_attempt_sequence: attempt_sequence(&sealed, &prepared.key),
            now_ms: 10_003,
        },
        binding: prepared.binding.clone(),
        key: prepared.key.clone(),
        worker: prepared.worker.clone(),
    };
    let won = applied(
        store
            .select_adaptive_winner(&selection)
            .await
            .expect("winner"),
    );
    adoption_from_won(prepared, won, recipe)
}

/// The steps by which a node closes what an earlier run of it had won but not
/// adopted. Once adopted, only the route's own End leads to a Close.
#[tokio::test]
async fn an_unadopted_winner_can_be_fenced_and_closed_but_an_adopted_one_cannot() {
    for_each_adaptive_backend(|store, _| async move {
        for adopted in [false, true] {
            let fixture = AttemptFixture::new(store.as_ref()).await;
            let adoption = ready_adoption(store.as_ref(), &fixture).await;
            if adopted {
                assert!(matches!(
                    store
                        .adopt_adaptive_winner(&adoption)
                        .await
                        .expect("adoption"),
                    AttemptAdoption::Applied(_)
                ));
            }
            let status = || async {
                store
                    .adaptive_request_status(
                        &fixture.claim.binding.key,
                        &fixture.claim.binding.principal,
                    )
                    .await
                    .expect("status")
                    .expect("request")
            };
            let context = |status: &RequestStatus| MutationContext {
                operation_id: Uuid::new_v4(),
                expected_request_sequence: status.sequence,
                expected_attempt_sequence: status.attempts[0].sequence,
                now_ms: 10_005,
            };
            let before = status().await;
            assert_eq!(before.attempts[0].phase, AttemptPhase::Winner);
            let fenced = store
                .fence_adaptive_attempt(&AttemptFence {
                    context: context(&before),
                    binding: fixture.claim.binding.clone(),
                    key: fixture.claim.key.clone(),
                    cancel_request: false,
                })
                .await
                .expect("definite answer");
            if adopted {
                assert_eq!(fenced, AttemptMutation::Refused(AttemptRefusal::WinnerLost));
                assert_eq!(status().await, before);
                continue;
            }
            let fenced = applied(fenced);
            assert_eq!(fenced.disposition, RequestDisposition::Open);
            assert_eq!(fenced.attempts[0].phase, AttemptPhase::Cleanup);
            let closed = applied(
                store
                    .close_adaptive_attempt(&AttemptClose {
                        context: context(&fenced),
                        binding: fixture.claim.binding.clone(),
                        key: fixture.claim.key.clone(),
                        worker_instance_id: fixture.claim.worker_instance_id,
                        serving_generation: fixture.claim.serving_generation,
                        cleanup_operation_id: fenced.attempts[0].last_operation_id,
                    })
                    .await
                    .expect("close"),
            );
            assert_eq!(closed.attempts[0].phase, AttemptPhase::Closed);
        }
    })
    .await;
}

/// A retried request carries every earlier attempt; select by exact key.
fn attempt_sequence(status: &RequestStatus, key: &AttemptKey) -> i64 {
    status
        .attempts
        .iter()
        .find(|attempt| attempt.key == *key)
        .expect("exact attempt row")
        .sequence
}

fn adoption_from_won(
    prepared: PreparedAttempt,
    won: RequestStatus,
    recipe: &str,
) -> AdaptiveAdoption {
    AdaptiveAdoption {
        context: MutationContext {
            operation_id: Uuid::new_v4(),
            expected_request_sequence: won.sequence,
            expected_attempt_sequence: attempt_sequence(&won, &prepared.key),
            now_ms: 10_004,
        },
        binding: prepared.binding.clone(),
        key: prepared.key.clone(),
        worker: prepared.worker,
        activation: MediaSessionActivation {
            incarnation_id: prepared.key.route_incarnation_id.to_string(),
            session_id: prepared.key.session_id.to_string(),
            principal: prepared.binding.principal,
            playback_id: prepared.binding.playback_id,
            recovery_epoch: prepared.binding.recovery_epoch.to_string(),
            expected_predecessor_incarnation_id: prepared
                .binding
                .expected_predecessor_incarnation_id
                .map(|id| id.to_string()),
            fence_predecessor: true,
            request_id: Some(prepared.binding.key.request_id),
            request_fingerprint: prepared.binding.request_fingerprint,
            owner_node_id: prepared.key.worker_node_id,
            recipe_json: recipe.into(),
            response_json: "{}".into(),
            publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: 10_004,
            lease_expires_at_ms: 30_000,
            expected_desired_revision: prepared.binding.expected_desired_revision,
        },
    }
}

#[tokio::test]
async fn adopt_rechecks_winner_epoch_predecessor_and_maintenance() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let adoption = ready_adoption(store.as_ref(), &fixture).await;
        let mut wrong = adoption.clone();
        wrong.activation.expected_predecessor_incarnation_id = Some(Uuid::new_v4().to_string());
        assert_eq!(
            store
                .adopt_adaptive_winner(&wrong)
                .await
                .expect("overlapping field mismatch"),
            AttemptAdoption::Refused(AttemptRefusal::Conflict)
        );
        let mut wrong_epoch = adoption.clone();
        wrong_epoch.key.owner_epoch = 2;
        assert!(store.adopt_adaptive_winner(&wrong_epoch).await.is_err());
        let committed = match store
            .adopt_adaptive_winner(&adoption)
            .await
            .expect("atomic adoption")
        {
            AttemptAdoption::Applied(outcome) => outcome,
            other => panic!("{other:?}"),
        };
        assert_eq!(committed.route.state, "active");
        assert_eq!(
            committed.route.publication_ready_at_ms,
            MEDIA_SESSION_PUBLICATION_BLOCKED
        );
        assert_eq!(committed.route.owner_epoch, adoption.key.owner_epoch);
        assert!(matches!(
            store
                .adopt_adaptive_winner(&adoption)
                .await
                .expect("complete exact replay"),
            AttemptAdoption::Replay(_)
        ));
        let mut changed = adoption.clone();
        changed.activation.response_json = "{\"changed\":true}".into();
        assert_eq!(
            store
                .adopt_adaptive_winner(&changed)
                .await
                .expect("replay cannot use pointer to bypass payload"),
            AttemptAdoption::Refused(AttemptRefusal::Conflict)
        );
        let status = store
            .adaptive_request_status(&fixture.claim.binding.key, &fixture.claim.binding.principal)
            .await
            .expect("original identity survives projection")
            .expect("request");
        assert_eq!(status.disposition, RequestDisposition::Adopted);
        let page = store
            .unclosed_adaptive_attempts(&AttemptInventoryQuery {
                worker_node_id: adoption.key.worker_node_id,
                after_attempt_id: None,
                limit: 128,
            })
            .await
            .expect("adopted is still physical debt");
        assert_eq!(page.entries.len(), 1);
    })
    .await;
}

/// Adopt leaves the route BLOCKED; only the original worker's exact
/// publication clears it, after which the ingress publication accepts it.
async fn assert_adopt_publishes_once_worker_publishes(
    store: &dyn Store,
    backend: &str,
    adoption: &AdaptiveAdoption,
) {
    let committed = match store
        .adopt_adaptive_winner(adoption)
        .await
        .expect("atomic adoption")
    {
        AttemptAdoption::Applied(outcome) => outcome,
        other => panic!("{backend}: {other:?}"),
    };
    assert_eq!(
        committed.route.publication_ready_at_ms,
        MEDIA_SESSION_PUBLICATION_BLOCKED
    );
    let principal = &adoption.binding.principal;
    let request = &adoption.binding.key.request_id;
    let route = &adoption.activation.incarnation_id;
    assert_eq!(
        store
            .publish_media_session_activation(principal, request, route, 10_005)
            .await
            .expect("ingress publication of a BLOCKED adoption"),
        None,
        "{backend}: a committed Adopt alone is never publishable"
    );
    let published = store
        .publish_adaptive_adoption(adoption, 10_005)
        .await
        .expect("worker publication")
        .expect("exact adopted route");
    assert_eq!(published.route.state, "active", "{backend}");
    assert_eq!(published.route.publication_ready_at_ms, 0, "{backend}");
    assert_eq!(
        published.route.owner_epoch, adoption.key.owner_epoch,
        "{backend}: the attempt epoch, which is its ordinal"
    );
    let replay = store
        .publish_adaptive_adoption(adoption, 10_006)
        .await
        .expect("replayed worker publication")
        .expect("same published route");
    assert_eq!(
        replay.route, published.route,
        "{backend}: a replay changes no row"
    );
    let ingress = store
        .publish_media_session_activation(principal, request, route, 10_007)
        .await
        .expect("ingress publication")
        .expect("the ingress accepts the worker-published adoption");
    assert_eq!(ingress.incarnation_id, *route, "{backend}");
    assert_eq!(ingress.owner_epoch, adoption.key.owner_epoch, "{backend}");
    assert_eq!(ingress.publication_ready_at_ms, 0, "{backend}");
}

#[tokio::test]
async fn adopted_route_is_published_by_its_worker_then_by_the_ingress() {
    for_each_adaptive_backend(|store, backend| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let adoption = ready_adoption(store.as_ref(), &fixture).await;
        assert_eq!(adoption.key.owner_epoch, 1);
        assert_adopt_publishes_once_worker_publishes(store.as_ref(), backend, &adoption).await;
    })
    .await;
}

#[tokio::test]
async fn retried_attempt_is_published_at_its_ordinal_owner_epoch() {
    for_each_adaptive_backend(|store, backend| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let first = applied(
            store
                .claim_adaptive_attempt(&fixture.claim)
                .await
                .expect("original ordinal-1 attempt"),
        );
        let fenced = applied(
            store
                .fence_adaptive_attempt(&AttemptFence {
                    context: MutationContext {
                        operation_id: Uuid::new_v4(),
                        expected_request_sequence: first.sequence,
                        expected_attempt_sequence: attempt_sequence(&first, &fixture.claim.key),
                        now_ms: 10_001,
                    },
                    binding: fixture.claim.binding.clone(),
                    key: fixture.claim.key.clone(),
                    cancel_request: false,
                })
                .await
                .expect("fence ordinal 1"),
        );
        let retry = AttemptFixture {
            claim: fixture.second(&fenced, false),
        };
        assert_eq!(
            (retry.claim.key.ordinal, retry.claim.key.owner_epoch),
            (2, 2)
        );
        let adoption = ready_adoption(store.as_ref(), &retry).await;
        assert_adopt_publishes_once_worker_publishes(store.as_ref(), backend, &adoption).await;
    })
    .await;
}

#[tokio::test]
async fn expired_preparation_stays_held_until_confirmed_reap() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let mut adoption = ready_adoption(store.as_ref(), &fixture).await;
        adoption.context.now_ms = 20_001;
        adoption.activation.now_ms = 20_001;
        assert_eq!(
            store
                .adopt_adaptive_winner(&adoption)
                .await
                .expect("deadline refusal"),
            AttemptAdoption::Refused(AttemptRefusal::Expired)
        );
        let page = store
            .unclosed_adaptive_attempts(&AttemptInventoryQuery {
                worker_node_id: adoption.key.worker_node_id,
                after_attempt_id: None,
                limit: 128,
            })
            .await
            .expect("no age filter");
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].attempt.phase, AttemptPhase::Winner);
        assert!(store
            .media_session_route_for_playback(
                &fixture.claim.binding.principal,
                &fixture.claim.binding.playback_id
            )
            .await
            .expect("no late pointer")
            .is_none());
    })
    .await;
}

async fn raw_refused(raw: &StrandedFieldOrder, sql: &str) -> bool {
    match raw {
        StrandedFieldOrder::Sqlite(path) => rusqlite::Connection::open(path)
            .expect("independent legacy writer")
            .execute_batch(sql)
            .is_err(),
        #[cfg(feature = "hiqlite-contract-tests")]
        StrandedFieldOrder::Hiqlite(client) => match client.batch(sql.to_owned()).await {
            Err(_) => true,
            Ok(results) => results.iter().any(Result::is_err),
        },
    }
}

#[tokio::test]
async fn legacy_writer_cannot_reacquire_or_activate_a_live_attempt() {
    for_each_adaptive_strandable_backend(|store,_,raw|async move {
        let fixture=AttemptFixture::new(store.as_ref()).await;
        let before=applied(store.claim_adaptive_attempt(&fixture.claim).await.expect("claim"));
        for sql in [
            format!("UPDATE media_session_requests SET claim_expires_at_ms=999999 WHERE request_id='{}'",fixture.claim.binding.key.request_id),
            format!("UPDATE media_sessions SET state='active',publication_ready_at_ms=0 WHERE incarnation_id='{}'",fixture.claim.key.route_incarnation_id),
            format!("DELETE FROM media_sessions WHERE incarnation_id='{}'",fixture.claim.key.route_incarnation_id),
            format!("DELETE FROM job_leases WHERE resource='session:{}'",fixture.claim.key.route_incarnation_id),
            format!("UPDATE job_leases SET fence=2 WHERE resource='session:{}'",fixture.claim.key.route_incarnation_id),
        ] {assert!(raw_refused(raw.as_ref(),&sql).await,"old SQL must refuse: {sql}");}
        assert_eq!(store.adaptive_request_status(&fixture.claim.binding.key,&fixture.claim.binding.principal).await.expect("debt remains"),Some(before));
    }).await;
}

#[tokio::test]
async fn adaptive_bounded_planning_snapshot_distinguishes_capacity_from_missing() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary};
    use plurx_core::store::BoundedPlaybackPlanningSnapshot::{CapacityExceeded, Found, Missing};

    for_each_adaptive_backend(|store, backend| async move {
        let root = format!("/media/bounded-{}", Uuid::new_v4());
        let library = store
            .create_library(&NewLibrary {
                name: root.clone(),
                paths: vec![root.clone().into()],
                kind: LibraryKind::Movies,
                anime: false,
            })
            .await
            .expect("library");
        let item_id = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Bounded snapshot".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file_id = store
            .upsert_file(
                item_id,
                &format!("{root}/source.mkv"),
                101,
                102,
                &Default::default(),
            )
            .await
            .expect("scanner row");
        let option = "playback.bounded_projection_contract";
        store
            .put_settings(&[(option, "model")])
            .await
            .expect("accepted setting");
        let ordinary = store
            .playback_planning_snapshot(file_id, &[option])
            .await
            .expect("ordinary read")
            .expect("source");
        let Found(bounded) = store
            .bounded_playback_planning_snapshot(file_id, &[option])
            .await
            .expect("bounded read")
        else {
            panic!("{backend} refused the ordinary source")
        };
        assert_eq!(bounded.file.id, ordinary.file.id, "{backend}");
        assert_eq!(bounded.file.path, ordinary.file.path, "{backend}");
        assert_eq!(bounded.item_title, ordinary.item_title, "{backend}");
        assert_eq!(bounded.probe_json, ordinary.probe_json, "{backend}");
        assert_eq!(bounded.settings, ordinary.settings, "{backend}");
        assert_eq!(bounded.capacity, ordinary.capacity, "{backend}");
        assert_eq!(bounded.generation, ordinary.generation, "{backend}");
        assert!(
            matches!(
                store
                    .bounded_playback_planning_snapshot(i64::MAX, &[option])
                    .await
                    .expect("missing read"),
                Missing
            ),
            "{backend}"
        );

        let oversize = "é".repeat(24 * 1024);
        store
            .put_settings(&[(option, &oversize)])
            .await
            .expect("store oversize setting");
        assert!(
            matches!(
                store
                    .bounded_playback_planning_snapshot(file_id, &[option])
                    .await
                    .expect("bounded refusal"),
                CapacityExceeded
            ),
            "{backend}"
        );
        let ordinary = store
            .playback_planning_snapshot(file_id, &[option])
            .await
            .expect("ordinary read")
            .expect("ordinary source remains readable");
        assert_eq!(ordinary.settings[option], oversize, "{backend}");
    })
    .await;
}

#[tokio::test]
async fn adaptive_shared_source_mapping_waits_for_exact_close_and_preserves_legacy_acquire() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary};
    use plurx_core::store::background_jobs_resources::{StorageDomainApply, StorageDomainMapping};

    for_each_adaptive_strandable_backend_with_source(true, |store, _, raw| async move {
        let root = format!("/media/adaptive-{}-{}", Uuid::new_v4(), "x".repeat(100));
        let sibling = format!("{root}-sibling");
        let library = store
            .create_library(&NewLibrary {
                name: "adaptive shared source".into(),
                paths: vec![root.clone().into(), sibling.clone().into()],
                kind: LibraryKind::Movies,
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "adaptive source".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file_id = store
            .upsert_file(
                item,
                &format!("{root}/source.mkv"),
                10,
                100,
                &Default::default(),
            )
            .await
            .expect("scanner row");
        let mapping = |domain_id: &str| StorageDomainMapping {
            library_id: library.id,
            root_path: root.clone(),
            domain_id: domain_id.to_owned(),
        };
        let initial = store
            .save_storage_domains(vec![mapping("shared-a")], None, 9_000)
            .await
            .expect("save initial map")
            .expect("initial revision");
        assert_eq!(
            store
                .apply_pending_storage_domains(9_001)
                .await
                .expect("apply initial map"),
            StorageDomainApply::Applied { revision: initial },
        );
        let snapshot = store
            .playback_planning_snapshot(file_id, &[])
            .await
            .expect("planning row")
            .expect("scanner input");
        let scope = store
            .adaptive_source_scope(file_id, 10, 100, snapshot.generation)
            .await
            .expect("authoritative source scope")
            .expect("mapped ordinary source");
        assert_eq!(scope.mapping_revision, initial);
        assert_eq!(
            scope.resource_keys,
            [
                format!("source_io:root/{}/{}", library.id, hex::encode_upper(&root)),
                "source_io:shared-a".to_owned(),
            ],
        );

        let mut current = AttemptFixture::new(store.as_ref()).await;
        current.claim.domains = scope.attempt_domains(&current.claim.key.worker_node_id);
        current.claim.binding.source_scope = Some(scope.clone());
        current.claim.binding.planning_generation = snapshot.generation;
        let mut rival = AttemptFixture::new_with_deadline(store.as_ref(), 30_000).await;
        rival.claim.domains = scope.attempt_domains(&rival.claim.key.worker_node_id);
        rival.claim.binding.source_scope = Some(scope);
        rival.claim.binding.planning_generation = snapshot.generation;
        let claimed = applied(
            store
                .claim_adaptive_attempt(&current.claim)
                .await
                .expect("mapped claim"),
        );
        let rival_claimed = applied(
            store
                .claim_adaptive_attempt(&rival.claim)
                .await
                .expect("independent mapped request"),
        );
        let mut forged = current.claim.clone();
        forged.worker_instance_id = Uuid::new_v4();
        assert!(!store
            .hold_adaptive_trial_domain(&forged, 10_002)
            .await
            .expect("forged worker is refused"));
        assert!(store
            .hold_adaptive_trial_domain(&current.claim, 10_002)
            .await
            .expect("mapped trial hold"));
        assert!(store
            .hold_adaptive_trial_domain(&current.claim, 10_003)
            .await
            .expect("replay original ownership"));
        assert!(!store
            .hold_adaptive_trial_domain(&rival.claim, 10_004)
            .await
            .expect("cross-request exclusion"));

        let mut prepared = current.prepared(&claimed);
        assert!(
            store.record_adaptive_prepared(&prepared).await.is_err(),
            "required held S1"
        );
        prepared.worker.held_source_version = Some("s1:1:2:10:100:0:100:0".into());
        let ready = applied(
            store
                .record_adaptive_prepared(&prepared)
                .await
                .expect("mapped prepared"),
        );
        assert_eq!(ready.attempts[0].worker.as_ref(), Some(&prepared.worker));

        let sibling_mapping = StorageDomainMapping {
            library_id: library.id,
            root_path: sibling,
            domain_id: "sibling-domain".into(),
        };
        let sibling_revision = store
            .save_storage_domains(
                vec![mapping("shared-a"), sibling_mapping.clone()],
                None,
                10_080,
            )
            .await
            .expect("save sibling mapping")
            .expect("sibling revision");
        assert_eq!(
            store
                .apply_pending_storage_domains(10_081)
                .await
                .expect("apply unrelated sibling root"),
            StorageDomainApply::Applied {
                revision: sibling_revision
            },
        );

        let legacy = AttemptFixture::new(store.as_ref()).await;
        let old = applied(
            store
                .claim_adaptive_attempt(&legacy.claim)
                .await
                .expect("old normal claim"),
        );
        assert!(old.binding.source_scope.is_none());
        assert_eq!(old.attempts[0].phase, AttemptPhase::Provisional);
        let revision = store
            .save_storage_domains(
                vec![mapping("shared-b"), sibling_mapping.clone()],
                None,
                10_100,
            )
            .await
            .expect("save affected map")
            .expect("pending revision");
        assert_eq!(
            store
                .apply_pending_storage_domains(10_101)
                .await
                .expect("defer mapping"),
            StorageDomainApply::Waiting { revision },
        );
        let legacy_apply = format!(
            "INSERT INTO background_job_commands(id,operation,request_json,result_json) \
             VALUES('{}','storage_domains_apply','{{\"now_ms\":10102}}',\
             '{{\"revision\":{revision},\"verdict\":\"applied\"}}')",
            Uuid::new_v4()
        );
        assert!(
            raw_refused(raw.as_ref(), &legacy_apply).await,
            "the original v1 write cannot apply"
        );
        assert_eq!(
            store.storage_domains().await.expect("old active map"),
            [mapping("shared-a"), sibling_mapping.clone()]
        );

        let original_claim = current.claim.clone();
        let rival_claim = rival.claim.clone();
        assert!(!store
            .hold_adaptive_trial_domain(&rival.claim, 20_000)
            .await
            .expect("expired incumbent remains exclusive"));
        for (fixture, current) in [(current, ready), (legacy, old), (rival, rival_claimed)] {
            let original = fixture.claim.key == original_claim.key;
            let contender = fixture.claim.binding.original_deadline_ms == 30_000;
            let now = if contender { 30_001 } else { 20_001 };
            if contender {
                assert!(store
                    .hold_adaptive_trial_domain(&fixture.claim, 20_004)
                    .await
                    .expect("exact Close released trial ownership"));
                assert!(!store
                    .hold_adaptive_trial_domain(&original_claim, 10_006)
                    .await
                    .expect("closed original cannot reacquire"));
            }
            let fence = AttemptFence {
                context: MutationContext {
                    operation_id: Uuid::new_v4(),
                    expected_request_sequence: current.sequence,
                    expected_attempt_sequence: current.attempts[0].sequence,
                    now_ms: now,
                },
                binding: fixture.claim.binding.clone(),
                key: fixture.claim.key.clone(),
                cancel_request: true,
            };
            let cleaning = applied(store.fence_adaptive_attempt(&fence).await.expect("fence"));
            if original {
                assert!(!store
                    .hold_adaptive_trial_domain(&rival_claim, now + 1)
                    .await
                    .expect("fenced incumbent remains exclusive"));
            }
            assert_eq!(
                store
                    .apply_pending_storage_domains(now + 1)
                    .await
                    .expect("unclosed map"),
                StorageDomainApply::Waiting { revision },
            );
            let close = AttemptClose {
                context: MutationContext {
                    operation_id: Uuid::new_v4(),
                    expected_request_sequence: cleaning.sequence,
                    expected_attempt_sequence: cleaning.attempts[0].sequence,
                    now_ms: now + 2,
                },
                binding: fixture.claim.binding,
                key: fixture.claim.key,
                worker_instance_id: fixture.claim.worker_instance_id,
                serving_generation: fixture.claim.serving_generation,
                cleanup_operation_id: fence.context.operation_id,
            };
            assert_eq!(
                applied(
                    store
                        .close_adaptive_attempt(&close)
                        .await
                        .expect("exact logical Close")
                )
                .attempts[0]
                    .phase,
                AttemptPhase::Closed,
            );
        }
        assert_eq!(
            store
                .apply_pending_storage_domains(30_004)
                .await
                .expect("apply after Close"),
            StorageDomainApply::Applied { revision },
        );
        assert_eq!(
            store.storage_domains().await.expect("new active map"),
            [mapping("shared-b"), sibling_mapping]
        );
    })
    .await;
}

#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test]
async fn three_voter_dvr_intent_waits_for_exact_trial_close_before_capture() {
    use hiqlite::{macros::params, Row};
    use plurx_core::dvr::{DvrKeepMode, DvrMatchMode, DvrRule};
    use plurx_core::live_tv_resource::{Capture, Command, Outcome, Record, Worker};

    #[derive(Debug, PartialEq, Eq)]
    struct Custody(i64, String, String);

    impl From<&mut Row<'_>> for Custody {
        fn from(row: &mut Row<'_>) -> Self {
            Self(
                row.get("capture_epoch"),
                row.get("worker_node_id"),
                row.get("worker_boot_id"),
            )
        }
    }

    async fn custody(client: &hiqlite::Client, recording_id: &str) -> Vec<Custody> {
        client
            .query_consistent_map(
                "SELECT capture_epoch,worker_node_id,worker_boot_id FROM dvr_capture_custody_grants
                 WHERE recording_id=$1 ORDER BY capture_epoch,worker_node_id,worker_boot_id",
                params!(recording_id),
            )
            .await
            .expect("read original custody for each physical grant")
    }

    async fn transport_custody(client: &hiqlite::Client, capture: &Capture) -> Vec<Custody> {
        client
            .query_consistent_map(
                "SELECT ingest_epoch AS capture_epoch,worker_node_id,worker_boot_id
                  FROM dvr_capture_custody_transports WHERE ingest_id=$1 ORDER BY ingest_epoch",
                params!(&capture.ingest_id),
            )
            .await
            .expect("read original transport custody")
    }

    fn exact_transport(capture: &Capture) -> Custody {
        Custody(
            capture.ingest_epoch,
            capture.worker.node_id.clone(),
            capture.worker.boot_id.clone(),
        )
    }

    fn exact_custody(capture: &Capture) -> Custody {
        Custody(
            capture.epoch,
            capture.worker.node_id.clone(),
            capture.worker.boot_id.clone(),
        )
    }

    with_adaptive_cluster(|cluster| {
        Box::pin(async move {
            let [(trial_node, trial), (dvr_node, dvr), (rival_node, rival)] =
                cluster.voter_stores().await;
            dvr.put_settings(&[
                ("live_tv.enabled", "1"),
                ("live_tv.config_generation", "1"),
                ("dvr.enabled", "1"),
            ])
            .await
            .expect("enable recording on the DVR voter");

            let mut original = AttemptFixture::new(trial.as_ref()).await;
            original.claim.key.worker_node_id = trial_node;
            let claimed = applied(
                trial
                    .claim_adaptive_attempt(&original.claim)
                    .await
                    .expect("original provisional claim"),
            );
            let mut contender = AttemptFixture::new_with_deadline(rival.as_ref(), 120_000).await;
            contender.claim.key.worker_node_id = rival_node;
            applied(
                rival
                    .claim_adaptive_attempt(&contender.claim)
                    .await
                    .expect("rival provisional claim"),
            );

            let mut wrong_worker = original.claim.clone();
            wrong_worker.worker_instance_id = Uuid::new_v4();
            assert!(!rival
                .hold_adaptive_dvr_trial(&wrong_worker, 10_002)
                .await
                .expect("wrong worker cannot acquire"));
            assert!(trial
                .hold_adaptive_dvr_trial(&original.claim, 10_003)
                .await
                .expect("reserve original DVR exclusion"));
            assert!(trial
                .hold_adaptive_dvr_trial(&original.claim, 10_004)
                .await
                .expect("recover the same already committed hold"));
            assert!(!rival
                .hold_adaptive_dvr_trial(&contender.claim, 10_005)
                .await
                .expect("rival refuses before any DVR intent"));

            let user_id = original
                .claim
                .binding
                .principal
                .local_user_id()
                .expect("fixture uses the original local user");
            let rule = DvrRule {
                id: Uuid::new_v4().to_string(),
                owner_user_id: user_id,
                priority: 1,
                name: "fixture DVR rule".into(),
                match_mode: DvrMatchMode::Title,
                match_value: "fixture dvr rule".into(),
                channel_id: Some("dvr-channel".into()),
                new_only: false,
                keep_mode: DvrKeepMode::All,
                keep_value: 0,
                pad_start_s: 0,
                pad_end_s: 0,
                enabled: true,
                created_at_ms: 10_006,
                updated_at_ms: 10_006,
            };
            assert!(dvr
                .put_dvr_rule(&rule)
                .await
                .expect("persist a rule while the old trial holds capture"));
            assert_eq!(
                rival
                    .get_dvr_rule(&rule.id)
                    .await
                    .expect("read rule intent"),
                Some(rule.clone()),
            );

            let mut row = contract_recording("dvr-intent", "dvr-channel", 10, user_id);
            row.capture_start = 10;
            row.origin = DvrOrigin::Manual;
            assert_eq!(
                dvr.insert_dvr_airing_if_absent(&row)
                    .await
                    .expect("persist a scheduled airing while the old trial holds capture"),
                DvrInsertOutcome::Inserted,
            );
            let capture = Command::ClaimCapture {
                capture: Capture {
                    recording_id: row.id.clone(),
                    epoch: 0,
                    worker: Worker {
                        node_id: dvr_node,
                        boot_id: Uuid::new_v4().to_string(),
                    },
                    ingest_id: String::new(),
                    ingest_epoch: 0,
                    storage_id: "contract-dvr".into(),
                    base_path: "/recordings/contract-dvr".into(),
                    generation: 1,
                    expires_at_ms: 0,
                    stopped: false,
                    deleted: false,
                    finalizer: None,
                    finalizer_epoch: 0,
                    published_path: None,
                },
                ingest_id: Uuid::new_v4().to_string(),
                limit: 1,
                reserve: 0,
                device_id: "dvr-device".into(),
                channel_id: row.channel_id.clone(),
            };
            assert_eq!(
                dvr.live_tv_resource_command(capture.clone(), 10_007)
                    .await
                    .expect("bound capture refuses under live trial"),
                Outcome::Conflict,
            );

            let client = cluster.client();
            let Command::ClaimCapture { capture: prior, .. } = &capture else {
                unreachable!("capture fixture");
            };
            let mut legacy = prior.clone();
            legacy.epoch = 1;
            let legacy_body = serde_json::to_string(&Record::Capture(legacy))
                .expect("serialize an old writer's capture");
            let legacy_error = client
                .execute(
                    "INSERT INTO live_tv_resource_records(id,kind,user_id,live,expires_at_ms,body)
                     VALUES($1,'capture',0,1,9223372036854775807,$2)",
                    params!(format!("capture:{}", row.id), legacy_body),
                )
                .await
                .expect_err("legacy SQL capture fails while the global trial is held");
            assert!(
                legacy_error
                    .to_string()
                    .contains("DVR capture admission conflicts with an adaptive trial"),
                "{legacy_error}"
            );
            assert!(custody(&client, &row.id).await.is_empty());

            let fence = AttemptFence {
                context: MutationContext {
                    operation_id: Uuid::new_v4(),
                    expected_request_sequence: claimed.sequence,
                    expected_attempt_sequence: claimed.attempts[0].sequence,
                    now_ms: 20_001,
                },
                binding: original.claim.binding.clone(),
                key: original.claim.key.clone(),
                cancel_request: true,
            };
            let cleaning = applied(
                trial
                    .fence_adaptive_attempt(&fence)
                    .await
                    .expect("fence an expired trial while cleanup is unknown"),
            );
            let close = AttemptClose {
                context: MutationContext {
                    operation_id: Uuid::new_v4(),
                    expected_request_sequence: cleaning.sequence,
                    expected_attempt_sequence: cleaning.attempts[0].sequence,
                    now_ms: 20_003,
                },
                binding: original.claim.binding.clone(),
                key: original.claim.key.clone(),
                worker_instance_id: original.claim.worker_instance_id,
                serving_generation: original.claim.serving_generation,
                cleanup_operation_id: fence.context.operation_id,
            };
            let mut wrong_close = close.clone();
            wrong_close.worker_instance_id = wrong_worker.worker_instance_id;
            assert_eq!(
                rival
                    .close_adaptive_attempt(&wrong_close)
                    .await
                    .expect("wrong Close"),
                AttemptMutation::Refused(AttemptRefusal::StaleBinding),
            );
            assert_eq!(
                dvr.live_tv_resource_command(capture.clone(), 20_004)
                    .await
                    .expect("expiry, fencing, and wrong Close leave capture blocked"),
                Outcome::Conflict,
            );
            assert_eq!(
                rival
                    .get_dvr_recording(&row.id)
                    .await
                    .expect("read durable recording intent")
                    .expect("recording intent survived")
                    .state,
                DvrState::Scheduled,
            );

            let closed = applied(
                trial
                    .close_adaptive_attempt(&close)
                    .await
                    .expect("commit original exact Close"),
            );
            assert_eq!(closed.attempts[0].phase, AttemptPhase::Closed);
            assert!(matches!(
                rival.close_adaptive_attempt(&close).await.expect("cross-voter Close replay"),
                AttemptMutation::Replay(status) if status.attempts[0].phase == AttemptPhase::Closed
            ));
            assert!(!trial
                .hold_adaptive_dvr_trial(&original.claim, 10_008)
                .await
                .expect("closed original cannot reacquire even with its original clock"));
            assert!(!rival
                .hold_adaptive_dvr_trial(&contender.claim, 20_005)
                .await
                .expect("durable DVR obligations block a fresh trial"));
            // An older coordinator can settle Close without the sidecar
            // release. Its orphaned hold must not block capture until some
            // unrelated trial happens to purge it.
            client
                .execute(
                    "INSERT INTO adaptive_trial_domain_holds(domain_key,attempt_id) VALUES('protected:dvr',$1)",
                    params!(original.claim.key.attempt_id.to_string()),
                )
                .await
                .expect("an older coordinator's Close leaves the DVR hold");
            let Outcome::Record(Record::Capture(first)) = dvr
                .live_tv_resource_command(capture.clone(), 20_006)
                .await
                .expect("claim capture after exact Close")
            else {
                panic!("expected an original physical capture grant");
            };
            assert_eq!(first.recording_id, row.id);
            assert_eq!(first.epoch, 1);
            assert_eq!(custody(&client, &row.id).await, [exact_custody(&first)]);
            #[derive(Debug, PartialEq, Eq)]
            struct Held(i64);
            impl From<&mut Row<'_>> for Held {
                fn from(row: &mut Row<'_>) -> Self {
                    Self(row.get("held"))
                }
            }
            assert_eq!(
                client
                    .query_consistent_map::<Held, _>(
                        "SELECT count(*) AS held FROM adaptive_trial_domain_holds",
                        params!(),
                    )
                    .await
                    .expect("read trial holds after capture"),
                [Held(0)],
                "the capture commit purges a Closed attempt's hold"
            );
            assert_eq!(
                trial
                    .get_dvr_recording(&row.id)
                    .await
                    .expect("read committed capture from former trial voter")
                    .expect("original recording")
                    .state,
                DvrState::Recording,
            );

            let mut successor_claim = capture;
            let Command::ClaimCapture {
                capture, ingest_id, ..
            } = &mut successor_claim
            else {
                unreachable!("capture fixture");
            };
            capture.worker = Worker {
                node_id: contender.claim.key.worker_node_id.clone(),
                boot_id: Uuid::new_v4().to_string(),
            };
            *ingest_id = Uuid::new_v4().to_string();
            let replacement_now = first.expires_at_ms + 1;
            let Outcome::Record(Record::Capture(second)) = rival
                .live_tv_resource_command(successor_claim, replacement_now)
                .await
                .expect("supersede expired capture without an original Detach")
            else {
                panic!("expected a replacement physical capture grant");
            };
            assert_eq!(second.recording_id, row.id);
            assert_eq!(second.epoch, 2);
            assert_eq!(
                custody(&client, &row.id).await,
                [exact_custody(&first), exact_custody(&second)],
            );

            assert_eq!(
                transport_custody(&client, &first).await,
                [exact_transport(&first)]
            );
            assert_eq!(
                transport_custody(&client, &second).await,
                [exact_transport(&second)]
            );

            let finalizer = Worker {
                node_id: original.claim.key.worker_node_id.clone(),
                boot_id: Uuid::new_v4().to_string(),
            };
            let publish_now = second.expires_at_ms + 1;
            let Outcome::Record(Record::Capture(finalizing)) = trial
                .live_tv_resource_command(
                    Command::ClaimFinalizer {
                        recording_id: row.id.clone(),
                        worker: finalizer.clone(),
                        storage_id: second.storage_id.clone(),
                        legacy: None,
                    },
                    publish_now,
                )
                .await
                .expect("remote finalizer takes the expired canonical capture")
            else {
                panic!("expected the remote finalizer grant");
            };
            let published_path = "/recordings/finalized.ts".to_owned();
            assert_eq!(
                trial
                    .live_tv_resource_command(
                        Command::PublishCapture {
                            recording_id: row.id.clone(),
                            worker: finalizer,
                            epoch: finalizing.finalizer_epoch,
                            path: published_path.clone(),
                            bytes: 8192,
                            gap_s: 0,
                            stopped_by: None,
                        },
                        publish_now + 1
                    )
                    .await
                    .expect("remote finalizer publishes while physical custody is unresolved"),
                Outcome::Applied,
            );
            let published = rival
                .get_dvr_recording(&row.id)
                .await
                .expect("read published DVR row")
                .expect("recording");
            assert!(matches!(
                published.state,
                DvrState::Done | DvrState::Partial
            ));
            assert_eq!(published.path.as_deref(), Some(published_path.as_str()));
            assert!(dvr
                .delete_dvr_rule(&rule.id)
                .await
                .expect("clear the enabled DVR rule"));
            assert!(!rival
                .hold_adaptive_dvr_trial(&contender.claim, publish_now + 2)
                .await
                .expect("apparent terminal publication does not settle either physical writer"));

            let detach = |epoch, worker| Command::DetachCapture {
                recording_id: row.id.clone(),
                epoch,
                worker,
            };
            let wrong_boot = Worker {
                node_id: first.worker.node_id.clone(),
                boot_id: Uuid::new_v4().to_string(),
            };
            for wrong in [
                detach(first.epoch, wrong_boot),
                detach(second.epoch, first.worker.clone()),
            ] {
                assert_eq!(
                    dvr.live_tv_resource_command(wrong, publish_now + 3)
                        .await
                        .expect("commit a nonmatching detach without release"),
                    Outcome::Fenced,
                );
            }
            assert_eq!(
                custody(&client, &row.id).await,
                [exact_custody(&first), exact_custody(&second)],
            );
            assert_eq!(
                dvr.live_tv_resource_command(
                    detach(first.epoch, first.worker.clone()),
                    publish_now + 4
                )
                .await
                .expect("settle exact original physical writer after supersession"),
                Outcome::Fenced,
            );
            assert_eq!(custody(&client, &row.id).await, [exact_custody(&second)]);
            assert!(!trial
                .hold_adaptive_dvr_trial(&contender.claim, publish_now + 5)
                .await
                .expect("the replacement physical writer still owns its capture"));
            assert_eq!(
                rival
                    .live_tv_resource_command(
                        detach(second.epoch, second.worker.clone()),
                        publish_now + 6
                    )
                    .await
                    .expect("settle exact successor physical writer"),
                Outcome::Applied,
            );
            assert!(custody(&client, &row.id).await.is_empty());
            assert!(!rival
                .hold_adaptive_dvr_trial(&contender.claim, publish_now + 7)
                .await
                .expect("writer Detach leaves both transport owners outstanding"));

            let release = |capture: &Capture, worker| Command::Release {
                ingest_id: capture.ingest_id.clone(),
                epoch: capture.ingest_epoch,
                worker,
            };
            let wrong_transport_worker = Worker {
                node_id: first.worker.node_id.clone(),
                boot_id: Uuid::new_v4().to_string(),
            };
            dvr.live_tv_resource_command(release(&first, wrong_transport_worker), publish_now + 8)
                .await
                .expect("wrong transport boot cannot discharge exact body custody");
            assert_eq!(
                transport_custody(&client, &first).await,
                [exact_transport(&first)],
            );
            dvr.live_tv_resource_command(release(&first, first.worker.clone()), publish_now + 9)
                .await
                .expect("exact original transport closes after canonical ingest expires");
            assert!(transport_custody(&client, &first).await.is_empty());
            assert_eq!(
                transport_custody(&client, &second).await,
                [exact_transport(&second)],
            );
            assert!(!rival
                .hold_adaptive_dvr_trial(&contender.claim, publish_now + 10)
                .await
                .expect("successor transport still holds physical custody"));
            rival
                .live_tv_resource_command(release(&second, second.worker.clone()), publish_now + 11)
                .await
                .expect("exact successor transport closes");
            assert!(transport_custody(&client, &second).await.is_empty());
            assert!(rival
                .hold_adaptive_dvr_trial(&contender.claim, publish_now + 12)
                .await
                .expect("both writer and transport epochs settled and DVR census is clear"));
        })
    })
    .await;
}
