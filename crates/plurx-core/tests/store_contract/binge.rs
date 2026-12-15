//! Binge plans (docs/features/PIPELINE-CONTRACT-BINGE.md, phase 2) on both
//! backends: the plan-show mirror is replaced whole and ends what belonged to
//! a plan that left; membership is `requested` until Curator shows the
//! person active; invitations are bound only to a plan their inviter
//! started, accepted into it (with the join queued in the same commit),
//! declined, absorbed or expired; a plan event is sequenced with the person's watch events; and a
//! deleted user's rows go with them.
use super::*;
use plurx_core::domain::{ItemKind, MetadataPatch, NewItem};
use plurx_core::store::binge::{
    BingeEpisode, BingeHolderRef, BingeMember, BingeMemberState, BingePlanEvent, BingePlanShow,
    InvitationAnswer, NewBingeInvitation, INVITATION_UNPLANNED_TTL_SECS,
};
use plurx_core::store::{BingeStore, JellyfinEntityKind, JellyfinIdentityStore};

const FROM: BingeEpisode = BingeEpisode {
    season: 1,
    episode: 1,
};

fn plan(plan_id: i64, tmdb: Option<i64>, imdb: Option<&str>) -> BingePlanShow {
    BingePlanShow {
        plan_id,
        tmdb,
        imdb: imdb.map(str::to_owned),
        requested_by: None,
    }
}

/// The user's wire id, the one Curator names as a plan's `requested_by`.
async fn wire<S: JellyfinIdentityStore + ?Sized>(store: &S, user: i64) -> String {
    store
        .jellyfin_entity_ids(JellyfinEntityKind::User, &[user])
        .await
        .expect("user wire id")
        .pop()
        .expect("allocated")
        .wire_id
        .to_string()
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
        let (show_42, _) = show(store.as_ref(), "Mirror", Some(1_399)).await;
        let shows = vec![
            plan(41, Some(95_396), None),
            plan(42, Some(1_399), Some("tt0903747")),
            // No id Curator could match by: skipped.
            plan(43, None, None),
            // A repeated plan keeps its first row.
            plan(41, Some(1), None),
        ];
        store
            .replace_plan_shows(&shows, 100)
            .await
            .expect("replace");
        let mut mirrored = vec![
            plan(41, Some(95_396), None),
            plan(42, Some(1_399), Some("tt0903747")),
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
        // The requester comes from a `binge_status` read and survives a
        // `plan_shows` refresh, which does not carry it.
        let b_wire = wire(store.as_ref(), b).await;
        assert!(store
            .binge_plan_set_requester(42, &b_wire, 101)
            .await
            .expect("requester"));
        assert!(
            !store
                .binge_plan_set_requester(43, &b_wire, 101)
                .await
                .expect("not open"),
            "{backend}"
        );
        store
            .replace_plan_shows(&shows, 102)
            .await
            .expect("refresh");
        mirrored[1].requested_by = Some(b_wire);
        assert_eq!(
            store.binge_plan_shows().await.expect("shows"),
            mirrored,
            "{backend}"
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
                show_item: show_42,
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

        // A member recorded after the read began, or in its first second,
        // is left for the next read.
        assert!(store
            .binge_member_activate(44, b, FROM, 300)
            .await
            .expect("b in 44"));
        assert!(store
            .binge_member_activate(45, b, FROM, 250)
            .await
            .expect("b in 45"));
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 250)
            .await
            .expect("an older read");
        assert_eq!(
            store.binge_members(44).await.expect("44").len(),
            1,
            "{backend}"
        );
        assert_eq!(
            store.binge_members(45).await.expect("45").len(),
            1,
            "{backend}: the same second is not before the read"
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
async fn invitations_join_only_the_plan_their_inviter_started() {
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
        let other = store
            .create_user("fox", "hash", false)
            .await
            .expect("fox")
            .id;
        let inviter_wire = wire(store.as_ref(), inviter).await;
        let invitee_wire = wire(store.as_ref(), invitee).await;
        let other_wire = wire(store.as_ref(), other).await;
        store
            .put_setting("monarr.watched_sync", "1")
            .await
            .expect("setting");
        let (show_item, episode) = show(store.as_ref(), "Open", Some(95_396)).await;
        let invitation = |id: &'static str, plan_id: Option<i64>| NewBingeInvitation {
            id,
            show_item,
            inviter,
            invitee,
            plan_id,
            created_at: 1_000,
        };
        assert!(store
            .binge_invitation_create(&invitation("inv_1", None))
            .await
            .expect("create"));
        assert!(!store
            .binge_invitation_create(&invitation("inv_1", None))
            .await
            .expect("again"));
        assert!(
            !store
                .binge_invitation_create(&NewBingeInvitation {
                    invitee: inviter,
                    ..invitation("inv_self", None)
                })
                .await
                .expect("self"),
            "{backend}: nobody invites themselves"
        );
        assert!(
            !store
                .binge_invitation_create(&NewBingeInvitation {
                    show_item: episode,
                    ..invitation("inv_episode", None)
                })
                .await
                .expect("episode"),
            "{backend}: an invitation is for a show"
        );
        assert!(
            !store
                .binge_invitation_create(&invitation("inv_early", Some(41)))
                .await
                .expect("no plan"),
            "{backend}: a named plan must be open"
        );
        assert_eq!(
            store
                .binge_invitation_list_for(invitee)
                .await
                .expect("list")
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            ["inv_1"]
        );

        // No plan for the show yet, and then an open plan whose requester is
        // not known: the invitation is bound to nothing, so an accept
        // changes nothing and queues nothing.
        assert_eq!(
            store
                .binge_invitation_accept("inv_1", invitee, FROM, 1_100, true)
                .await
                .expect("early"),
            InvitationAnswer::NoOpenPlan,
            "{backend}"
        );
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 1_200)
            .await
            .expect("plan opens");
        assert_eq!(
            store
                .binge_invitation_accept("inv_1", invitee, FROM, 1_250, true)
                .await
                .expect("unbound"),
            InvitationAnswer::NoOpenPlan,
            "{backend}: an open plan on the show is not the inviter's until a read says so"
        );
        assert!(store.binge_members(41).await.expect("members").is_empty());
        assert!(
            deliver_watch_signals(store.as_ref()).await.is_empty(),
            "{backend}: a refused accept queues no join"
        );

        // A `binge_status` read names the inviter as the requester: bound.
        assert!(store
            .binge_plan_set_requester(41, &inviter_wire, 1_260)
            .await
            .expect("requester"));
        assert_eq!(
            store
                .binge_invitation_list_for(invitee)
                .await
                .expect("list")[0]
                .plan_id,
            Some(41),
            "{backend}"
        );
        assert!(store
            .binge_invitation_create(&invitation("inv_bound", Some(41)))
            .await
            .expect("bound at creation"));
        assert!(
            !store
                .binge_invitation_create(&NewBingeInvitation {
                    inviter: invitee,
                    invitee: other,
                    ..invitation("inv_not_theirs", Some(41))
                })
                .await
                .expect("not the requester"),
            "{backend}: only the requester names their plan"
        );
        // The show comes from the item, not the caller: a plan for another
        // show is refused, and the stored ids are the item's.
        let (elsewhere, _) = show(store.as_ref(), "Elsewhere", Some(2_024)).await;
        assert!(
            !store
                .binge_invitation_create(&NewBingeInvitation {
                    show_item: elsewhere,
                    ..invitation("inv_elsewhere", Some(41))
                })
                .await
                .expect("another show"),
            "{backend}: a plan for another show is refused"
        );
        assert!(store
            .binge_invitation_list_for(invitee)
            .await
            .expect("list")
            .iter()
            .all(|i| i.show_tmdb == Some(95_396) && i.show_imdb.is_none()));

        assert_eq!(
            store
                .binge_invitation_accept("inv_1", inviter, FROM, 1_300, true)
                .await
                .expect("wrong person"),
            InvitationAnswer::NotFound
        );
        assert_eq!(
            store
                .binge_invitation_accept("inv_1", invitee, FROM, 1_300, true)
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
        let sent = deliver_watch_signals(store.as_ref()).await;
        assert_eq!(sent.len(), 1, "{backend}: the join commits with the accept");
        assert_eq!(sent[0]["event"], "binge_join");
        assert_eq!(sent[0]["plan_id"], 41);
        assert_eq!(sent[0]["invitation"], "inv_1");
        assert_eq!(
            sent[0]["from"],
            serde_json::json!({"season": 1, "episode": 1})
        );
        assert_eq!(sent[0]["user_id"], invitee_wire);
        assert_eq!(sent[0]["tmdb"], 95_396);
        assert_eq!(sent[0]["at"], 1_300);
        assert_eq!(
            store
                .binge_invitation_accept("inv_1", invitee, FROM, 1_400, true)
                .await
                .expect("repeat"),
            InvitationAnswer::NotPending
        );
        assert!(deliver_watch_signals(store.as_ref()).await.is_empty());

        assert_eq!(
            store
                .binge_invitation_decline("inv_bound", invitee)
                .await
                .expect("decline"),
            InvitationAnswer::Done { plan_id: Some(41) }
        );
        assert_eq!(
            store
                .binge_invitation_decline("inv_bound", invitee)
                .await
                .expect("again"),
            InvitationAnswer::NotPending
        );

        // An absorbed start: the inviter's invitations for a show whose open
        // plan someone else started expire, unless made after the read
        // began, which the next read decides.
        let (absorbed_show, _) = show(store.as_ref(), "Absorbed", Some(1_399)).await;
        let absorbed = |id: &'static str, created_at: i64| NewBingeInvitation {
            id,
            show_item: absorbed_show,
            inviter,
            invitee,
            plan_id: None,
            created_at,
        };
        assert!(store
            .binge_invitation_create(&absorbed("inv_absorbed", 1_000))
            .await
            .expect("create"));
        assert!(store
            .binge_invitation_create(&absorbed("inv_late", 2_000))
            .await
            .expect("create"));
        store
            .replace_plan_shows(
                &[plan(41, Some(95_396), None), plan(51, Some(1_399), None)],
                1_500,
            )
            .await
            .expect("someone else's plan opens");
        assert!(store
            .binge_plan_set_requester(51, &other_wire, 1_500)
            .await
            .expect("requester"));
        assert_eq!(
            store
                .binge_invitation_accept("inv_absorbed", invitee, FROM, 1_600, false)
                .await
                .expect("absorbed"),
            InvitationAnswer::NotPending,
            "{backend}: an absorbed start's invitation expired"
        );
        assert!(store.binge_members(51).await.expect("members").is_empty());
        assert_eq!(
            store
                .binge_invitation_accept("inv_late", invitee, FROM, 1_600, false)
                .await
                .expect("late"),
            InvitationAnswer::NoOpenPlan,
            "{backend}: never bound to someone else's plan"
        );

        // A week bound to no plan: expired, even with someone else's plan
        // open on the show.
        let (unplanned_show, _) = show(store.as_ref(), "Unplanned", Some(77)).await;
        assert!(store
            .binge_invitation_create(&NewBingeInvitation {
                show_item: unplanned_show,
                ..invitation("inv_unplanned", None)
            })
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
            ["inv_late"]
        );
        assert_eq!(
            store
                .binge_invitation_expire(2_000 + INVITATION_UNPLANNED_TTL_SECS)
                .await
                .expect("expire"),
            1,
            "{backend}: another person's open plan does not keep it alive"
        );
        assert!(store
            .binge_invitation_list_for(invitee)
            .await
            .expect("list")
            .is_empty());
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
        let requester = wire(&sqlite, user).await;
        assert!(sqlite
            .binge_plan_set_requester(41, &requester, 10)
            .await
            .expect("requester"));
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

/// Settle every claimable row as delivered and return each body with the
/// row it came from, in claim order.
async fn deliver_rows(store: &dyn Store) -> Vec<(serde_json::Value, OutboxEntry)> {
    let mut delivered = Vec::new();
    loop {
        let due = store.due_watched(50).await.expect("claim rows");
        if due.is_empty() {
            return delivered;
        }
        for entry in due {
            store
                .settle_watched(&OutboxEntry {
                    attempts: 1,
                    status: "ok".into(),
                    next_at: 0,
                    ..entry.clone()
                })
                .await
                .expect("settle row");
            delivered.push((
                serde_json::from_str(&entry.payload).expect("row body"),
                entry,
            ));
        }
    }
}

/// `(event, user or holder_ref, consent, plan_show)` for each delivered row.
fn shape(rows: &[(serde_json::Value, OutboxEntry)]) -> Vec<(String, String, String, bool)> {
    let mut shapes = rows
        .iter()
        .map(|(body, entry)| {
            let who = body
                .get("user")
                .or_else(|| body.get("holder_ref"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let event = match body.get("finished").and_then(serde_json::Value::as_bool) {
                Some(finished) => format!("holder:{finished}"),
                None => body["event"].as_str().unwrap_or_default().to_owned(),
            };
            (event, who, entry.consent.clone(), entry.plan_show)
        })
        .collect::<Vec<_>>();
    shapes.sort();
    shapes
}

fn row(event: &str, who: &str, consent: &str, plan_show: bool) -> (String, String, String, bool) {
    (event.into(), who.into(), consent.into(), plan_show)
}

/// Curator `PIPELINE_CONTRACT.md` §4.8, "Which events cinema sends", decided
/// in the watch write on both backends from Cinema's own `binge_member`: an
/// active member of the open plan is named on its show whatever the
/// setting; a requested member and anyone else get an anonymous `holder`,
/// named events only with the setting on; any other show is as before. A
/// beat in the middle of a watch-through still writes nothing.
#[tokio::test]
async fn the_consent_table_decides_who_is_named_on_a_plan_show() {
    for_each_backend(|store, backend| async move {
        let mut users = Vec::new();
        for name in ["mia", "ash", "olu", "sto"] {
            users.push(store.create_user(name, "hash", false).await.expect(name).id);
        }
        let [active, asked, other, stranger] = users[..] else {
            unreachable!()
        };
        // Allocated before the writes, so the bodies carry it as written.
        let active_wire = wire(store.as_ref(), active).await;
        let (_, planned) = show(store.as_ref(), "Planned", Some(95_396)).await;
        let (_, unplanned) = show(store.as_ref(), "Unplanned", Some(1_399)).await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("plan");
        assert!(store
            .binge_member_activate(41, active, FROM, 20)
            .await
            .expect("active"));
        assert!(store
            .binge_member_request(41, asked, FROM, 20)
            .await
            .expect("asked"));
        let holder_ref = |user_id, holder_ref: &str| BingeHolderRef {
            plan_id: 41,
            user_id,
            holder_ref: holder_ref.into(),
        };
        store
            .replace_holder_refs(&[
                holder_ref(active, "h_active"),
                holder_ref(asked, "h_asked"),
                holder_ref(other, "h_other"),
            ])
            .await
            .expect("holder refs");
        let watch = |user, item, positions: &'static [i64]| {
            let store = Arc::clone(&store);
            async move {
                for &position in positions {
                    store
                        .put_progress(user, item, position, Some(100_000))
                        .await
                        .expect("progress");
                }
            }
        };

        // Setting off. Each beat list starts a watch-through, beats in its
        // middle, and finishes it.
        for user in [active, asked, other, stranger] {
            watch(user, planned, &[60_000]).await;
        }
        let pending = store.watched_outbox_counts().await.expect("counts").0;
        for user in [active, asked, other, stranger] {
            watch(user, planned, &[70_000, 80_000]).await;
        }
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            pending,
            "{backend}: a mid-watch beat queued a row"
        );
        for user in [active, asked, other, stranger] {
            watch(user, planned, &[96_000]).await;
        }
        watch(active, unplanned, &[60_000, 96_000]).await;
        let off = deliver_rows(store.as_ref()).await;
        assert_eq!(
            shape(&off),
            vec![
                row("holder:false", "h_asked", "anonymous", true),
                row("holder:false", "h_other", "anonymous", true),
                row("holder:true", "h_asked", "anonymous", true),
                row("holder:true", "h_other", "anonymous", true),
                row("started", "mia", "member", true),
                row("watched", "mia", "member", true),
            ],
            "{backend}: setting off"
        );
        for (body, entry) in &off {
            if body["event"] == "holder" {
                for key in ["user", "user_id", "user_ref", "seq", "source"] {
                    assert!(body.get(key).is_none(), "{backend}: {key} in {body}");
                }
                assert_eq!(body["kind"], "episode", "{backend}");
                assert_eq!(body["tmdb"], 95_396, "{backend}");
                assert_eq!(
                    (body["season"].as_i64(), body["episode"].as_i64()),
                    (Some(1), Some(1))
                );
                assert!(body["at"].as_i64().is_some(), "{backend}: {body}");
                assert_eq!(body["issuer"], store.instance_id().await.expect("issuer"));
                assert!(entry.user_ref.is_some(), "{backend}: ordered per user");
            } else {
                assert_eq!(body["user_id"], active_wire.as_str(), "{backend}");
            }
        }

        // Setting on: anyone else on the plan's show is named as well as
        // held; any other show is as before, under the setting.
        store
            .put_setting("monarr.watched_sync", "1")
            .await
            .expect("setting on");
        for user in [asked, other, stranger] {
            watch(user, planned, &[1_000, 60_000]).await;
        }
        watch(stranger, unplanned, &[60_000]).await;
        let on = deliver_rows(store.as_ref()).await;
        assert_eq!(
            shape(&on),
            vec![
                row("holder:false", "h_asked", "anonymous", true),
                row("holder:false", "h_other", "anonymous", true),
                row("started", "ash", "setting", true),
                row("started", "olu", "setting", true),
                row("started", "sto", "setting", false),
                row("started", "sto", "setting", true),
            ],
            "{backend}: setting on"
        );
    })
    .await;
}

/// Deleting a user queues a `binge_leave`, with their wire id, for every
/// plan they joined or asked to join, and for nothing they were only
/// invited to or held. The user-delete cleanup, which deletes their other
/// queued rows, keeps it, and keeps a leave they queued themselves.
#[tokio::test]
async fn deleting_a_user_leaves_the_plans_they_joined_or_asked_to_join() {
    for_each_backend(|store, backend| async move {
        let mut users = Vec::new();
        for name in ["jo", "ask", "inv", "hold", "quit"] {
            users.push(store.create_user(name, "hash", false).await.expect(name).id);
        }
        let [joined, asked, invited, held, quit] = users[..] else {
            unreachable!()
        };
        let (first_show, first) = show(store.as_ref(), "First", Some(95_396)).await;
        let (second_show, _) = show(store.as_ref(), "Second", Some(1_399)).await;
        store
            .replace_plan_shows(
                &[plan(41, Some(95_396), None), plan(42, Some(1_399), None)],
                10,
            )
            .await
            .expect("plans");
        assert!(store
            .binge_member_activate(41, joined, FROM, 20)
            .await
            .expect("joined"));
        assert!(store
            .binge_member_request(42, joined, FROM, 21)
            .await
            .expect("joined asks too"));
        assert!(store
            .binge_member_request(41, asked, FROM, 20)
            .await
            .expect("asked"));
        assert!(store
            .binge_member_activate(42, quit, FROM, 20)
            .await
            .expect("quit joins"));
        assert!(store
            .binge_invitation_create(&NewBingeInvitation {
                id: "inv_only",
                show_item: first_show,
                inviter: joined,
                invitee: invited,
                plan_id: None,
                created_at: 30,
            })
            .await
            .expect("invitation"));
        store
            .replace_holder_refs(&[BingeHolderRef {
                plan_id: 41,
                user_id: held,
                holder_ref: "h_held".into(),
            }])
            .await
            .expect("holder ref");
        let mut wires = std::collections::BTreeMap::new();
        for user in [joined, asked, invited, held, quit] {
            wires.insert(user, wire(store.as_ref(), user).await);
        }
        // The joined member's delivered `started` is the `seq` to beat; their
        // queued `watched` goes with them.
        store
            .put_progress(joined, first, 60_000, Some(100_000))
            .await
            .expect("started");
        let started = deliver_rows(store.as_ref()).await;
        assert_eq!(started.len(), 1, "{backend}: {started:?}");
        let counter_floor = started[0].0["seq"].as_i64().expect("seq");
        store
            .put_progress(joined, first, 96_000, Some(100_000))
            .await
            .expect("watched");
        // `quit` leaves on their own, then is deleted before it is sent.
        assert!(store
            .enqueue_plan_event(
                quit,
                second_show,
                &BingePlanEvent::Leave { plan_id: 42 },
                40
            )
            .await
            .expect("own leave"));
        assert!(store.binge_member_leave(42, quit).await.expect("left"));
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            2,
            "{backend}"
        );

        for user in [joined, asked, invited, held, quit] {
            assert!(store.delete_user(user).await.expect("delete"), "{backend}");
        }
        let mut leaves = Vec::new();
        for (body, entry) in deliver_rows(store.as_ref()).await {
            assert_eq!(body["event"], "binge_leave", "{backend}: {body}");
            assert!(entry.plan_show, "{backend}");
            assert_eq!(entry.consent, "action", "{backend}");
            assert_eq!(
                entry.user_ref, None,
                "{backend}: detached from the reusable id"
            );
            leaves.push((
                body["user"].as_str().expect("user").to_owned(),
                body["plan_id"].as_i64().expect("plan"),
                body["user_id"].as_str().expect("user_id").to_owned(),
                body,
            ));
        }
        leaves.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        assert_eq!(
            leaves
                .iter()
                .map(|(user, plan_id, user_id, _)| (user.as_str(), *plan_id, user_id.clone()))
                .collect::<Vec<_>>(),
            vec![
                ("ask", 41, wires[&asked].clone()),
                ("jo", 41, wires[&joined].clone()),
                ("jo", 42, wires[&joined].clone()),
                ("quit", 42, wires[&quit].clone()),
            ],
            "{backend}: joined or asked only; invitees and holders send nothing"
        );
        let issuer = store.instance_id().await.expect("issuer");
        for (user, plan_id, _, body) in &leaves {
            assert_eq!(body["issuer"], issuer, "{backend}");
            if user == "jo" {
                assert_eq!(body["kind"], "show", "{backend}");
                assert_eq!(body["tmdb"], if *plan_id == 41 { 95_396 } else { 1_399 });
                let seq = body["seq"].as_i64().expect("seq");
                assert!(
                    seq > counter_floor,
                    "{backend}: {seq} after {counter_floor}"
                );
                assert!(seq >= body["at"].as_i64().expect("at") * 1000, "{backend}");
                assert!(body["at"].as_i64().expect("at") >= 21, "{backend}: {body}");
            }
        }
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            0,
            "{backend}: the deleted user's watch row went with them"
        );
    })
    .await;
}
