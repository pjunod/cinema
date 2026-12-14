//! Binge plans (docs/features/PIPELINE-CONTRACT-BINGE.md, phase 2) on both
//! backends: the plan-show mirror is replaced whole and ends what belonged to
//! a plan that left; membership is `requested` until Curator shows the
//! person active; invitations are accepted into an open plan, declined or
//! expired; a plan event is sequenced with the person's watch events; and a
//! deleted user's rows go with them.
use super::*;
use plurx_core::domain::{ItemKind, MetadataPatch, NewItem};
use plurx_core::store::binge::{
    BingeEpisode, BingeHolderRef, BingeMember, BingeMemberState, BingePlanEvent, BingePlanShow,
    InvitationAnswer, NewBingeInvitation, INVITATION_UNPLANNED_TTL_SECS,
};
use plurx_core::store::BingeStore;

const FROM: BingeEpisode = BingeEpisode {
    season: 1,
    episode: 1,
};

fn plan(plan_id: i64, tmdb: Option<i64>, imdb: Option<&str>) -> BingePlanShow {
    BingePlanShow {
        plan_id,
        tmdb,
        imdb: imdb.map(str::to_owned),
    }
}

/// A show with the given TMDB id (or none), with one season and one
/// episode: `(show, episode)`.
async fn show(store: &dyn Store, title: &str, tmdb: Option<i64>) -> (i64, i64) {
    let library = store
        .create_library(&NewLibrary {
            name: format!("Binge {title}"),
            kind: LibraryKind::Shows,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = |kind, parent_id, season, episode, title: &str| NewItem {
        library_id: library.id,
        kind,
        parent_id,
        title: title.into(),
        year: None,
        season_number: season,
        episode_number: episode,
    };
    let show = store
        .insert_item(&item(ItemKind::Show, None, None, None, title))
        .await
        .expect("show");
    if let Some(tmdb) = tmdb {
        store
            .apply_metadata(
                show,
                &MetadataPatch {
                    tmdb_id: Some(tmdb),
                    ..Default::default()
                },
            )
            .await
            .expect("show ids");
    }
    let season = store
        .insert_item(&item(ItemKind::Season, Some(show), Some(1), None, "S1"))
        .await
        .expect("season");
    let episode = store
        .insert_item(&item(
            ItemKind::Episode,
            Some(season),
            Some(1),
            Some(1),
            "E1",
        ))
        .await
        .expect("episode");
    (show, episode)
}

fn member(
    plan_id: i64,
    user_id: i64,
    from: BingeEpisode,
    joined_at: i64,
    state: BingeMemberState,
) -> BingeMember {
    BingeMember {
        plan_id,
        user_id,
        from,
        joined_at,
        state,
    }
}

#[tokio::test]
async fn the_plan_show_mirror_is_replaced_whole_and_ends_what_left() {
    for_each_backend(|store, backend| async move {
        let a = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let b = store.create_user("bo", "hash", false).await.expect("bo").id;
        let shows = vec![
            plan(41, Some(95_396), None),
            plan(42, None, Some("tt0903747")),
            // No id Curator could match by: skipped.
            plan(43, None, None),
            // A repeated plan keeps its first row.
            plan(41, Some(1), None),
        ];
        store
            .replace_plan_shows(&shows, 100)
            .await
            .expect("replace");
        let mirrored = vec![
            plan(41, Some(95_396), None),
            plan(42, None, Some("tt0903747")),
        ];
        assert_eq!(
            store.binge_plan_shows().await.expect("shows"),
            mirrored,
            "{backend}"
        );
        store
            .replace_plan_shows(&shows, 101)
            .await
            .expect("replace again");
        assert_eq!(
            store.binge_plan_shows().await.expect("shows"),
            mirrored,
            "{backend}: replacing with the same list changes nothing"
        );

        assert!(store
            .binge_member_request(41, a, FROM, 90)
            .await
            .expect("a joins 41"));
        assert!(store
            .binge_member_activate(42, b, FROM, 90)
            .await
            .expect("b in 42"));
        store
            .replace_holder_refs(&[
                BingeHolderRef {
                    plan_id: 41,
                    user_id: b,
                    holder_ref: "h_41b".into(),
                },
                BingeHolderRef {
                    plan_id: 42,
                    user_id: a,
                    holder_ref: "h_42a".into(),
                },
                // Not an open plan, and not a user: dropped.
                BingeHolderRef {
                    plan_id: 43,
                    user_id: a,
                    holder_ref: "h_43a".into(),
                },
                BingeHolderRef {
                    plan_id: 41,
                    user_id: b + 1_000,
                    holder_ref: "h_gone".into(),
                },
            ])
            .await
            .expect("holder refs");
        assert_eq!(
            store.binge_holder_ref(41, b).await.expect("ref"),
            Some("h_41b".into())
        );
        assert_eq!(
            store.binge_holder_ref(43, a).await.expect("ref"),
            None,
            "{backend}"
        );
        assert_eq!(
            store.binge_holder_ref(41, b + 1_000).await.expect("ref"),
            None
        );
        assert!(store
            .binge_invitation_create(&NewBingeInvitation {
                id: "inv_42",
                show_item: 1,
                show_tmdb: None,
                show_imdb: Some("tt0903747"),
                inviter: b,
                invitee: a,
                plan_id: Some(42),
                created_at: 95,
            })
            .await
            .expect("invitation"));

        // Plan 42 ends: its member, holder ref and pending invitation go.
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 200)
            .await
            .expect("42 ends");
        assert!(
            store.binge_members(42).await.expect("42").is_empty(),
            "{backend}"
        );
        assert_eq!(
            store.binge_holder_ref(42, a).await.expect("ref"),
            None,
            "{backend}"
        );
        assert!(store
            .binge_invitation_list_for(a)
            .await
            .expect("invitations")
            .is_empty());
        assert_eq!(
            store.binge_members(41).await.expect("41"),
            vec![member(41, a, FROM, 90, BingeMemberState::Requested)]
        );
        assert_eq!(
            store.binge_holder_ref(41, b).await.expect("ref"),
            Some("h_41b".into())
        );

        // A member recorded after the read began is left for the next read.
        assert!(store
            .binge_member_activate(44, b, FROM, 300)
            .await
            .expect("b in 44"));
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 250)
            .await
            .expect("an older read");
        assert_eq!(
            store.binge_members(44).await.expect("44").len(),
            1,
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn membership_is_requested_until_active_and_leaving_removes_it() {
    for_each_backend(|store, backend| async move {
        let user = store.create_user("cy", "hash", false).await.expect("cy").id;
        let later = BingeEpisode {
            season: 2,
            episode: 3,
        };
        assert!(store
            .binge_member_request(41, user, FROM, 10)
            .await
            .expect("ask"));
        assert_eq!(
            store.binge_members(41).await.expect("members"),
            vec![member(41, user, FROM, 10, BingeMemberState::Requested)],
            "{backend}: a request is not consent"
        );
        assert!(store
            .binge_member_request(41, user, later, 11)
            .await
            .expect("ask again"));
        assert_eq!(
            store.binge_members(41).await.expect("members"),
            vec![member(41, user, later, 10, BingeMemberState::Requested)],
            "{backend}: asking again moves `from` and keeps the request"
        );
        assert!(store
            .binge_member_activate(41, user, FROM, 12)
            .await
            .expect("active"));
        assert!(!store
            .binge_member_activate(41, user, FROM, 13)
            .await
            .expect("again"));
        // A paused member picking up again moves `from` and stays active.
        assert!(store
            .binge_member_request(41, user, FROM, 14)
            .await
            .expect("resume"));
        assert_eq!(
            store.binge_members(41).await.expect("members"),
            vec![member(41, user, FROM, 10, BingeMemberState::Active)],
            "{backend}"
        );
        assert!(store.binge_member_leave(41, user).await.expect("leave"));
        assert!(!store
            .binge_member_leave(41, user)
            .await
            .expect("leave again"));
        assert!(store.binge_members(41).await.expect("members").is_empty());
        assert!(
            !store
                .binge_member_request(41, user + 1_000, FROM, 15)
                .await
                .expect("no user"),
            "{backend}: a member must be a user"
        );
    })
    .await;
}

#[tokio::test]
async fn invitations_are_accepted_into_an_open_plan_declined_or_expired() {
    for_each_backend(|store, backend| async move {
        let inviter = store
            .create_user("dee", "hash", false)
            .await
            .expect("dee")
            .id;
        let invitee = store
            .create_user("eli", "hash", false)
            .await
            .expect("eli")
            .id;
        let (show_item, _) = show(store.as_ref(), "Open", Some(95_396)).await;
        let invitation = |id: &'static str, tmdb: i64, plan_id: Option<i64>| NewBingeInvitation {
            id,
            show_item,
            show_tmdb: Some(tmdb),
            show_imdb: None,
            inviter,
            invitee,
            plan_id,
            created_at: 1_000,
        };
        assert!(store
            .binge_invitation_create(&invitation("inv_1", 95_396, None))
            .await
            .expect("create"));
        assert!(!store
            .binge_invitation_create(&invitation("inv_1", 95_396, None))
            .await
            .expect("again"));
        assert!(
            !store
                .binge_invitation_create(&NewBingeInvitation {
                    invitee: inviter,
                    ..invitation("inv_self", 95_396, None)
                })
                .await
                .expect("self"),
            "{backend}: nobody invites themselves"
        );
        let pending = store
            .binge_invitation_list_for(invitee)
            .await
            .expect("list");
        assert_eq!(
            pending.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            ["inv_1"]
        );

        // No open plan for the show yet: nothing changes.
        assert_eq!(
            store
                .binge_invitation_accept("inv_1", invitee, FROM, 1_100)
                .await
                .expect("early"),
            InvitationAnswer::NoOpenPlan,
            "{backend}"
        );
        assert_eq!(
            store
                .binge_invitation_list_for(invitee)
                .await
                .expect("list")
                .len(),
            1
        );

        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 1_200)
            .await
            .expect("plan opens");
        assert_eq!(
            store
                .binge_invitation_accept("inv_1", inviter, FROM, 1_300)
                .await
                .expect("wrong person"),
            InvitationAnswer::NotFound
        );
        assert_eq!(
            store
                .binge_invitation_accept("inv_1", invitee, FROM, 1_300)
                .await
                .expect("accept"),
            InvitationAnswer::Done { plan_id: Some(41) },
            "{backend}"
        );
        assert_eq!(
            store.binge_members(41).await.expect("members"),
            vec![member(
                41,
                invitee,
                FROM,
                1_300,
                BingeMemberState::Requested
            )],
            "{backend}: an accept is a request until Curator shows them active"
        );
        assert_eq!(
            store
                .binge_invitation_accept("inv_1", invitee, FROM, 1_400)
                .await
                .expect("repeat"),
            InvitationAnswer::NotPending
        );
        assert!(store
            .binge_invitation_list_for(invitee)
            .await
            .expect("list")
            .is_empty());

        assert!(store
            .binge_invitation_create(&invitation("inv_2", 95_396, None))
            .await
            .expect("create"));
        assert_eq!(
            store
                .binge_invitation_decline("inv_2", invitee)
                .await
                .expect("decline"),
            InvitationAnswer::Done { plan_id: None }
        );
        assert_eq!(
            store
                .binge_invitation_decline("inv_2", invitee)
                .await
                .expect("again"),
            InvitationAnswer::NotPending
        );

        // A week with no plan for the show: expired. An invitation whose show
        // has an open plan is waiting to be accepted, not expired.
        assert!(store
            .binge_invitation_create(&invitation("inv_3", 1_399, None))
            .await
            .expect("create"));
        assert!(store
            .binge_invitation_create(&invitation("inv_4", 95_396, None))
            .await
            .expect("create"));
        let due = 1_000 + INVITATION_UNPLANNED_TTL_SECS;
        assert_eq!(
            store.binge_invitation_expire(due - 1).await.expect("early"),
            0,
            "{backend}"
        );
        assert_eq!(
            store.binge_invitation_expire(due).await.expect("expire"),
            1,
            "{backend}"
        );
        assert_eq!(
            store
                .binge_invitation_list_for(invitee)
                .await
                .expect("list")
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            ["inv_4"]
        );
        assert_eq!(
            store
                .binge_invitation_accept("inv_3", invitee, FROM, due)
                .await
                .expect("expired"),
            InvitationAnswer::NotPending
        );
    })
    .await;
}

#[tokio::test]
async fn plan_events_are_sequenced_with_the_persons_watch_events() {
    use plurx_core::store::JellyfinEntityKind;
    for_each_backend(|store, backend| async move {
        let user = store
            .create_user("viewer", "hash", false)
            .await
            .expect("user")
            .id;
        let (show_item, episode) = show(store.as_ref(), "Sequenced", Some(95_396)).await;
        let (bare_show, _) = show(store.as_ref(), "No ids", None).await;
        let issuer = store.instance_id().await.expect("issuer");
        let wire = store
            .jellyfin_entity_ids(JellyfinEntityKind::User, &[user])
            .await
            .expect("user wire id")
            .pop()
            .expect("allocated")
            .wire_id;
        store
            .put_setting("monarr.watched_sync", "1")
            .await
            .expect("consent");
        store
            .put_progress(user, episode, 60_000, Some(100_000))
            .await
            .expect("started");

        let join = BingePlanEvent::Join {
            plan_id: 41,
            from: FROM,
            invitation: Some("inv_1"),
        };
        // Times far below the watch event's: `seq` still rises.
        assert!(store
            .enqueue_plan_event(
                user,
                show_item,
                &BingePlanEvent::Start {
                    from: FROM,
                    invitations: 1
                },
                1
            )
            .await
            .expect("start"));
        assert!(store
            .enqueue_plan_event(user, show_item, &join, 2)
            .await
            .expect("join"));
        assert!(store
            .enqueue_plan_event(user, show_item, &BingePlanEvent::Leave { plan_id: 41 }, 3)
            .await
            .expect("leave"));
        assert!(
            !store
                .enqueue_plan_event(user, bare_show, &join, 4)
                .await
                .expect("no ids"),
            "{backend}"
        );
        assert!(!store
            .enqueue_plan_event(user, episode, &join, 4)
            .await
            .expect("not a show"));
        assert!(!store
            .enqueue_plan_event(user + 1_000, show_item, &join, 4)
            .await
            .expect("no user"));
        store
            .put_progress(user, episode, 96_000, Some(100_000))
            .await
            .expect("watched");

        let sent = deliver_watch_signals(store.as_ref()).await;
        assert_eq!(
            sent.iter()
                .map(|body| body["event"].as_str().expect("event"))
                .collect::<Vec<_>>(),
            [
                "started",
                "binge_start",
                "binge_join",
                "binge_leave",
                "watched"
            ],
            "{backend}: head-of-line per (user, show) keeps the queue order"
        );
        let seqs = sent
            .iter()
            .map(|body| body["seq"].as_i64().expect("seq"))
            .collect::<Vec<_>>();
        assert!(
            seqs.windows(2).all(|pair| pair[0] < pair[1]),
            "{backend}: {seqs:?}"
        );

        let start = &sent[1];
        assert_eq!(
            start["from"],
            serde_json::json!({"season": 1, "episode": 1})
        );
        assert_eq!(start["invitations"], 1);
        assert_eq!(start["kind"], "show");
        assert_eq!(start["tmdb"], 95_396);
        assert!(start.get("plan_id").is_none(), "{backend}: {start}");
        let join = &sent[2];
        assert_eq!(join["plan_id"], 41);
        assert_eq!(join["invitation"], "inv_1");
        assert_eq!(join["at"], 2);
        assert_eq!(join["user"], "viewer");
        assert_eq!(join["user_id"], wire.to_string());
        assert_eq!(join["issuer"], issuer);
        assert_eq!(sent[3]["plan_id"], 41);
        assert!(sent[3].get("from").is_none());
    })
    .await;
}

#[tokio::test]
async fn skips_are_set_and_cleared_and_a_deleted_users_binge_rows_go_with_them() {
    for_each_backend(|store, backend| async move {
        let keeper = store
            .create_user("fay", "hash", false)
            .await
            .expect("fay")
            .id;
        let leaver = store
            .create_user("gus", "hash", false)
            .await
            .expect("gus")
            .id;
        let (show_item, episode) = show(store.as_ref(), "Gone", Some(95_396)).await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("plan");

        store
            .binge_skip_set(leaver, episode, 20)
            .await
            .expect("skip");
        store
            .binge_skip_set(leaver, episode, 21)
            .await
            .expect("skip again");
        assert_eq!(
            store.binge_skips(leaver).await.expect("skips"),
            vec![(episode, 21)]
        );
        assert!(store
            .binge_skip_clear(leaver, episode)
            .await
            .expect("clear"));
        assert!(!store
            .binge_skip_clear(leaver, episode)
            .await
            .expect("clear again"));
        store
            .binge_skip_set(leaver, episode, 22)
            .await
            .expect("skip");
        store
            .binge_skip_set(keeper, episode, 22)
            .await
            .expect("skip");

        for user in [keeper, leaver] {
            assert!(store
                .binge_member_activate(41, user, FROM, 30)
                .await
                .expect("member"));
        }
        store
            .replace_holder_refs(&[
                BingeHolderRef {
                    plan_id: 41,
                    user_id: keeper,
                    holder_ref: "h_k".into(),
                },
                BingeHolderRef {
                    plan_id: 41,
                    user_id: leaver,
                    holder_ref: "h_l".into(),
                },
            ])
            .await
            .expect("refs");
        for (id, inviter, invitee) in [("inv_a", keeper, leaver), ("inv_b", leaver, keeper)] {
            assert!(store
                .binge_invitation_create(&NewBingeInvitation {
                    id,
                    show_item,
                    show_tmdb: Some(95_396),
                    show_imdb: None,
                    inviter,
                    invitee,
                    plan_id: None,
                    created_at: 40,
                })
                .await
                .expect("invitation"));
        }

        assert!(store.delete_user(leaver).await.expect("delete"));
        assert_eq!(
            store.binge_holder_ref(41, leaver).await.expect("ref"),
            None,
            "{backend}"
        );
        assert_eq!(
            store.binge_holder_ref(41, keeper).await.expect("ref"),
            Some("h_k".into())
        );
        assert!(
            store.binge_skips(leaver).await.expect("skips").is_empty(),
            "{backend}"
        );
        assert_eq!(
            store.binge_skips(keeper).await.expect("skips"),
            vec![(episode, 22)]
        );
        assert_eq!(
            store.binge_members(41).await.expect("members"),
            vec![member(41, keeper, FROM, 30, BingeMemberState::Active)],
            "{backend}"
        );
        assert!(
            store
                .binge_invitation_list_for(keeper)
                .await
                .expect("invitations")
                .is_empty(),
            "{backend}: an invitation from a deleted user goes too"
        );
    })
    .await;
}

/// Import copies people's binge choices and not what the poller rebuilds;
/// the contract reset clears every binge table.
#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn import_copies_binge_choices_and_reset_clears_every_binge_table() {
    use plurx_core::store::binge::BingeInvitationState;
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let store = open_contract_hiqlite_store(&cluster).await;
    store
        .validation_reset_contract_state()
        .await
        .expect("reset replicated import target");

    let source = tempfile::tempdir().expect("binge import fixture directory");
    let source_path = populated_current_import_fixture(source.path());
    let (user, invitee, episode) = {
        let sqlite = SqliteStore::open(&source_path).expect("open import fixture");
        let user = sqlite
            .create_user("binger", "hash", false)
            .await
            .expect("user")
            .id;
        let invitee = sqlite
            .create_user("guest", "hash", false)
            .await
            .expect("guest")
            .id;
        let (show_item, episode) = show(&sqlite, "Imported", Some(95_396)).await;
        sqlite
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("plan");
        assert!(sqlite
            .binge_member_activate(41, user, FROM, 20)
            .await
            .expect("member"));
        sqlite
            .binge_skip_set(user, episode, 30)
            .await
            .expect("skip");
        sqlite
            .replace_holder_refs(&[BingeHolderRef {
                plan_id: 41,
                user_id: user,
                holder_ref: "h".into(),
            }])
            .await
            .expect("ref");
        assert!(sqlite
            .binge_invitation_create(&NewBingeInvitation {
                id: "inv_import",
                show_item,
                show_tmdb: Some(95_396),
                show_imdb: None,
                inviter: user,
                invitee,
                plan_id: Some(41),
                created_at: 40,
            })
            .await
            .expect("invitation"));
        (user, invitee, episode)
    };
    let prepared = prepare_sqlite_import(source.path()).expect("prepare binge import");
    store
        .import_sqlite_backup(
            &prepared.backup_path,
            &prepared.backup_sha256,
            prepared.schema_version,
        )
        .await
        .expect("import binge rows");

    assert_eq!(
        store.binge_members(41).await.expect("members"),
        vec![member(41, user, FROM, 20, BingeMemberState::Active)]
    );
    assert_eq!(
        store.binge_skips(user).await.expect("skips"),
        vec![(episode, 30)]
    );
    let invitations = store
        .binge_invitation_list_for(invitee)
        .await
        .expect("invitations");
    assert_eq!(invitations.len(), 1);
    assert_eq!(invitations[0].state, BingeInvitationState::Pending);
    assert_eq!(invitations[0].plan_id, Some(41));
    assert!(
        store.binge_plan_shows().await.expect("shows").is_empty(),
        "the mirror is rebuilt"
    );
    assert_eq!(
        store.binge_holder_ref(41, user).await.expect("ref"),
        None,
        "refs are rebuilt"
    );

    store
        .replace_plan_shows(&[plan(41, Some(95_396), None)], 50)
        .await
        .expect("plan");
    store
        .replace_holder_refs(&[BingeHolderRef {
            plan_id: 41,
            user_id: user,
            holder_ref: "h".into(),
        }])
        .await
        .expect("ref");
    store
        .validation_reset_contract_state()
        .await
        .expect("reset binge rows");
    assert!(store.binge_plan_shows().await.expect("shows").is_empty());
    assert!(store.binge_members(41).await.expect("members").is_empty());
    assert!(store.binge_skips(user).await.expect("skips").is_empty());
    assert!(store
        .binge_invitation_list_for(invitee)
        .await
        .expect("invitations")
        .is_empty());
    assert_eq!(store.binge_holder_ref(41, user).await.expect("ref"), None);
}
