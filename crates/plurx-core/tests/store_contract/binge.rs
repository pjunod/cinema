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
    BingeEpisode, BingeHolderRef, BingeJoinOutcome, BingeLeaveOutcome, BingeMember,
    BingeMemberState, BingePlanEvent, BingePlanShow, BingeStartOutcome, BingeStartRequest,
    InvitationAnswer, NewBingeInvitation, WiredHolderRef, INVITATION_UNPLANNED_TTL_SECS,
    START_INTENT_TTL_SECS,
};
use plurx_core::store::{JellyfinEntityKind, JellyfinIdentityStore};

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

/// `refs` with each user's live wire id (allocated if missing; empty for
/// a user that does not exist), as `merge_holder_refs` takes them.
async fn wired<S: JellyfinIdentityStore + ?Sized>(
    store: &S,
    refs: &[BingeHolderRef],
) -> Vec<WiredHolderRef> {
    let mut out = Vec::new();
    for holder in refs {
        let wire_id = store
            .jellyfin_entity_ids(JellyfinEntityKind::User, &[holder.user_id])
            .await
            .expect("user wire id")
            .pop()
            .map(|id| id.wire_id.to_string())
            .unwrap_or_default();
        out.push(WiredHolderRef {
            holder: holder.clone(),
            wire_id,
        });
    }
    out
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
            .merge_holder_refs(
                &wired(
                    store.as_ref(),
                    &[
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
                    ],
                )
                .await,
                0,
            )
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
            .binge_skip_clear(leaver, episode, 21)
            .await
            .expect("clear"));
        assert!(!store
            .binge_skip_clear(leaver, episode, 21)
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
            .merge_holder_refs(
                &wired(
                    store.as_ref(),
                    &[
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
                    ],
                )
                .await,
                0,
            )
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
    use plurx_core::store::{BingeStore, WatchedOutboxStore};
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
            .merge_holder_refs(
                &wired(
                    &sqlite,
                    &[BingeHolderRef {
                        plan_id: 41,
                        user_id: user,
                        holder_ref: "h".into(),
                    }],
                )
                .await,
                0,
            )
            .await
            .expect("ref");
        // The guest withdrew a start a drain had claimed (Curator may have
        // it): it still owes its leave.
        let (withdrawn, _) = show(&sqlite, "Withdrawn", Some(1_399)).await;
        wire(&sqlite, invitee).await;
        sqlite
            .binge_start(&start_of("s_import", invitee, withdrawn, &[], 25))
            .await
            .expect("start");
        assert!(sqlite
            .due_watched(500)
            .await
            .expect("claim")
            .iter()
            .any(|entry| entry.user_ref == Some(invitee)));
        assert_eq!(
            sqlite
                .binge_leave(invitee, withdrawn, 26)
                .await
                .expect("withdraw"),
            BingeLeaveOutcome::StartLeft
        );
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
    let intents = store.binge_start_intents(invitee).await.expect("intents");
    assert_eq!(intents.len(), 1);
    assert!(intents[0].left, "a withdrawn start keeps its leave");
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
        .merge_holder_refs(
            &wired(
                &store,
                &[BingeHolderRef {
                    plan_id: 41,
                    user_id: user,
                    holder_ref: "h".into(),
                }],
            )
            .await,
            0,
        )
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
        .binge_start_intents(invitee)
        .await
        .expect("intents")
        .is_empty());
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
            .merge_holder_refs(
                &wired(
                    store.as_ref(),
                    &[
                        holder_ref(active, "h_active"),
                        holder_ref(asked, "h_asked"),
                        holder_ref(other, "h_other"),
                    ],
                )
                .await,
                0,
            )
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
                assert_eq!(entry.user_ref, None, "{backend}: no drain may name it");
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

/// A `holder` row has no `user_ref`, so no drain can add the person's id to
/// it, yet it keeps the person's lane for the show (`anon_user`):
/// `finished: true` never overtakes `finished: false`, a holder waits behind
/// the person's named row, and deleting the person deletes it.
#[tokio::test]
async fn holder_rows_keep_their_lane_and_go_with_their_user() {
    for_each_backend(|store, backend| async move {
        let ash = store
            .create_user("ash", "hash", false)
            .await
            .expect("ash")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        let (_, episode) = show(store.as_ref(), "Lane", Some(95_396)).await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("plan");
        store
            .merge_holder_refs(
                &wired(
                    store.as_ref(),
                    &[
                        BingeHolderRef {
                            plan_id: 41,
                            user_id: ash,
                            holder_ref: "h_ash".into(),
                        },
                        BingeHolderRef {
                            plan_id: 41,
                            user_id: bo,
                            holder_ref: "h_bo".into(),
                        },
                    ],
                )
                .await,
                0,
            )
            .await
            .expect("holder refs");
        for position in [60_000, 96_000] {
            store
                .put_progress(ash, episode, position, Some(100_000))
                .await
                .expect("progress");
        }
        for finished in [false, true] {
            let mut due = store.due_watched(50).await.expect("claim");
            assert_eq!(due.len(), 1, "{backend}: one per lane: {due:?}");
            let entry = due.remove(0);
            let body: serde_json::Value = serde_json::from_str(&entry.payload).expect("body");
            assert_eq!(body["finished"], finished, "{backend}: {body}");
            assert_eq!(entry.user_ref, None, "{backend}");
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

        store
            .put_setting("monarr.watched_sync", "1")
            .await
            .expect("setting on");
        store
            .put_progress(bo, episode, 60_000, Some(100_000))
            .await
            .expect("started");
        assert_eq!(store.watched_outbox_counts().await.expect("counts").0, 2);
        let due = store.due_watched(50).await.expect("claim");
        assert_eq!(due.len(), 1, "{backend}: the holder waits behind: {due:?}");
        assert_eq!(due[0].consent, "setting", "{backend}");
        assert!(store.delete_user(bo).await.expect("delete"));
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            0,
            "{backend}: the holder went with its user"
        );
    })
    .await;
}

/// Which plan a watch belongs to: a show matched by IMDb id alone counts; a
/// movie whose TMDB id equals a planned show's is not that show; and with two
/// mirror rows for one show, an active member of either is a member.
#[tokio::test]
async fn plan_shows_match_by_either_id_never_a_movie_and_any_plan_the_member_is_in() {
    for_each_backend(|store, backend| async move {
        let mia = store
            .create_user("mia", "hash", false)
            .await
            .expect("mia")
            .id;
        let ola = store
            .create_user("ola", "hash", false)
            .await
            .expect("ola")
            .id;
        let (_, planned) = show(store.as_ref(), "Twice", Some(95_396)).await;
        let (imdb_show, imdb_episode) = show(store.as_ref(), "Imdb only", None).await;
        store
            .apply_metadata(
                imdb_show,
                &MetadataPatch {
                    imdb_id: Some("tt0903747".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("imdb id");
        let movies = store
            .create_library(&NewLibrary {
                name: "Binge Movies".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("movies");
        let movie = store
            .insert_item(&NewItem {
                library_id: movies.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Same number".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("movie");
        store
            .apply_metadata(
                movie,
                &MetadataPatch {
                    tmdb_id: Some(95_396),
                    ..Default::default()
                },
            )
            .await
            .expect("movie ids");
        store
            .replace_plan_shows(
                &[
                    plan(41, Some(95_396), None),
                    plan(43, None, Some("tt0903747")),
                    plan(44, Some(95_396), None),
                ],
                10,
            )
            .await
            .expect("plans");
        for plan_id in [43, 44] {
            assert!(store
                .binge_member_activate(plan_id, mia, FROM, 20)
                .await
                .expect("active"));
        }
        store
            .merge_holder_refs(
                &wired(
                    store.as_ref(),
                    &[
                        BingeHolderRef {
                            plan_id: 41,
                            user_id: mia,
                            holder_ref: "h_mia".into(),
                        },
                        BingeHolderRef {
                            plan_id: 41,
                            user_id: ola,
                            holder_ref: "h_ola".into(),
                        },
                    ],
                )
                .await,
                0,
            )
            .await
            .expect("holder refs");
        for (user, item) in [
            (mia, planned),
            (ola, planned),
            (mia, imdb_episode),
            (mia, movie),
        ] {
            store
                .put_progress(user, item, 60_000, Some(100_000))
                .await
                .expect("started");
        }
        let rows = deliver_rows(store.as_ref()).await;
        assert_eq!(
            shape(&rows),
            vec![
                row("holder:false", "h_ola", "anonymous", true),
                row("started", "mia", "member", true),
                row("started", "mia", "member", true),
            ],
            "{backend}"
        );
        let mut ids = rows
            .iter()
            .filter(|(body, _)| body["event"] == "started")
            .map(|(body, _)| {
                (
                    body["tmdb"].as_i64(),
                    body["imdb"].as_str().map(str::to_owned),
                )
            })
            .collect::<Vec<_>>();
        ids.sort();
        assert_eq!(
            ids,
            vec![(None, Some("tt0903747".into())), (Some(95_396), None)],
            "{backend}: the movie with the show's TMDB number sent nothing"
        );
    })
    .await;
}

/// Deleting a user queues a `binge_leave`, with their wire id, for every
/// plan Curator has seen them in: active, or a request whose `binge_join`
/// was queued (by an accept or a join) and is no longer pending. A request
/// whose join is still pending is dropped with it; a request that never
/// queued a join, an invitation never accepted, a holder and a user with no
/// wire id send nothing. The user-delete cleanup, which deletes the user's
/// other queued rows, keeps the leaves, and a leave the user queued.
#[tokio::test]
async fn deleting_a_user_leaves_the_plans_curator_has_seen_them_in() {
    for_each_backend(|store, backend| async move {
        let mut users = Vec::new();
        for name in [
            "jo", "acc", "pend", "silent", "inv", "hold", "quit", "nowire",
        ] {
            users.push(store.create_user(name, "hash", false).await.expect(name).id);
        }
        let [jo, acc, pend, silent, invited, held, quit, nowire] = users[..] else {
            unreachable!()
        };
        let mut wires = std::collections::BTreeMap::new();
        for user in [jo, acc, pend, silent, invited, held, quit] {
            wires.insert(user, wire(store.as_ref(), user).await);
        }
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
            .binge_plan_set_requester(42, &wires[&jo], 10)
            .await
            .expect("requester"));
        for (plan_id, user) in [(41, jo), (42, quit), (41, nowire)] {
            assert!(store
                .binge_member_activate(plan_id, user, FROM, 20)
                .await
                .expect("active"));
        }
        for (plan_id, user) in [(42, jo), (41, pend), (41, silent)] {
            assert!(store
                .binge_member_request(plan_id, user, FROM, 21)
                .await
                .expect("asked"));
        }
        let join = |plan_id| BingePlanEvent::Join {
            plan_id,
            from: FROM,
            invitation: None,
        };
        assert!(store
            .enqueue_plan_event(jo, second_show, &join(42), 22)
            .await
            .expect("jo asks"));
        assert!(store
            .binge_invitation_create(&NewBingeInvitation {
                id: "inv_acc",
                show_item: second_show,
                inviter: jo,
                invitee: acc,
                plan_id: Some(42),
                created_at: 30,
            })
            .await
            .expect("invitation to accept"));
        assert_eq!(
            store
                .binge_invitation_accept("inv_acc", acc, FROM, 31, true)
                .await
                .expect("accept"),
            InvitationAnswer::Done { plan_id: Some(42) }
        );
        assert!(store
            .binge_invitation_create(&NewBingeInvitation {
                id: "inv_only",
                show_item: first_show,
                inviter: jo,
                invitee: invited,
                plan_id: None,
                created_at: 30,
            })
            .await
            .expect("invitation"));
        store
            .merge_holder_refs(
                &wired(
                    store.as_ref(),
                    &[BingeHolderRef {
                        plan_id: 41,
                        user_id: held,
                        holder_ref: "h_held".into(),
                    }],
                )
                .await,
                0,
            )
            .await
            .expect("holder ref");
        store
            .put_setting("monarr.watched_sync", "1")
            .await
            .expect("setting on");
        store
            .put_progress(jo, first, 60_000, Some(100_000))
            .await
            .expect("started");
        // Curator has the joins and the start; jo's start is the seq to beat.
        let delivered = deliver_rows(store.as_ref()).await;
        let counter_floor = delivered
            .iter()
            .filter(|(body, _)| body["user"] == "jo")
            .filter_map(|(body, _)| body["seq"].as_i64())
            .max()
            .expect("jo's seq");

        // Still queued at the delete: jo's watched, pend's join, quit's leave.
        store
            .put_progress(jo, first, 96_000, Some(100_000))
            .await
            .expect("watched");
        assert!(store
            .enqueue_plan_event(pend, first_show, &join(41), 40)
            .await
            .expect("pend asks"));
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
            3,
            "{backend}"
        );

        for user in [jo, acc, pend, silent, invited, held, quit, nowire] {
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
                ("acc", 42, wires[&acc].clone()),
                ("jo", 41, wires[&jo].clone()),
                ("jo", 42, wires[&jo].clone()),
                ("quit", 42, wires[&quit].clone()),
            ],
            "{backend}: only plans Curator has seen the person in"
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
            "{backend}: jo's watched and pend's unsent join went with them"
        );
    })
    .await;
}

/// A requested member's leave depends on what became of their queued
/// `binge_join`: delivered, claimed by a drain, or already tried (a timeout
/// may have reached Curator) sends a leave; a join no drain claimed is
/// dropped with the user, and one that failed terminally sends nothing.
#[tokio::test]
async fn a_requested_members_leave_follows_what_became_of_their_join() {
    for_each_backend(|store, backend| async move {
        let (show_id, _) = show(store.as_ref(), "Asked", Some(95_396)).await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("plan");
        let join = BingePlanEvent::Join {
            plan_id: 41,
            from: FROM,
            invitation: None,
        };
        let mut users = Vec::new();
        for name in ["sent", "failed", "tried", "claimed", "unclaimed"] {
            let user = store.create_user(name, "hash", false).await.expect(name).id;
            wire(store.as_ref(), user).await;
            assert!(store
                .binge_member_request(41, user, FROM, 20)
                .await
                .expect("asked"));
            assert!(store
                .enqueue_plan_event(user, show_id, &join, 30)
                .await
                .expect("join"));
            if name == "sent" {
                deliver_rows(store.as_ref()).await;
            } else if name != "unclaimed" {
                let mut due = store.due_watched(50).await.expect("claim");
                assert_eq!(due.len(), 1, "{backend}: {name}");
                let entry = due.remove(0);
                let settled = match name {
                    "failed" => Some(("failed", 0)),
                    "tried" => Some(("pending", i64::MAX / 2)),
                    _ => None,
                };
                if let Some((status, next_at)) = settled {
                    store
                        .settle_watched(&OutboxEntry {
                            attempts: 1,
                            status: status.into(),
                            next_at,
                            ..entry
                        })
                        .await
                        .expect("settle");
                }
            }
            users.push(user);
        }
        for user in users {
            assert!(store.delete_user(user).await.expect("delete"), "{backend}");
        }
        let mut left = deliver_rows(store.as_ref())
            .await
            .into_iter()
            .map(|(body, _)| {
                assert_eq!(body["event"], "binge_leave", "{backend}: {body}");
                body["user"].as_str().expect("user").to_owned()
            })
            .collect::<Vec<_>>();
        left.sort();
        assert_eq!(
            left,
            vec!["claimed", "sent", "tried"],
            "{backend}: only joins Curator may have seen"
        );
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            0,
            "{backend}: the unsent joins went with their users"
        );
    })
    .await;
}

/// "Send watch state to Curator" bumps the setting epoch and drops every
/// holder ref only when its value changes, in the same write; refs computed
/// under an older epoch are not written; the poller reads only requested
/// members whose join Curator has; and with no node lacking the capability
/// the cluster is ready for plans.
#[tokio::test]
async fn the_watch_sync_epoch_rotates_holder_refs_and_activation_waits_for_the_join() {
    use plurx_core::store::keys::{BINGE_WATCH_SYNC_EPOCH, MONARR_WATCHED_SYNC};
    for_each_backend(|store, backend| async move {
        let (show_id, _) = show(store.as_ref(), "Epoch", Some(95_396)).await;
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("plan");
        let refs = |holder_ref: &str| {
            vec![BingeHolderRef {
                plan_id: 41,
                user_id: ada,
                holder_ref: holder_ref.into(),
            }]
        };
        let setting = |key: &'static str| {
            let store = Arc::clone(&store);
            async move { store.get_setting(key).await.expect("setting") }
        };
        assert!(store
            .merge_holder_refs(&wired(store.as_ref(), &refs("h_0")).await, 0)
            .await
            .expect("epoch 0"));
        assert!(
            !store
                .put_watch_sync_setting(false, 20)
                .await
                .expect("off to off"),
            "{backend}: absent is off"
        );
        assert_eq!(setting(BINGE_WATCH_SYNC_EPOCH).await, None, "{backend}");
        assert_eq!(
            store
                .binge_holder_ref(41, ada)
                .await
                .expect("ref")
                .as_deref(),
            Some("h_0"),
            "{backend}: no change, no rotation"
        );
        assert!(store.put_watch_sync_setting(true, 21).await.expect("on"));
        assert_eq!(setting(MONARR_WATCHED_SYNC).await.as_deref(), Some("1"));
        assert_eq!(
            setting(BINGE_WATCH_SYNC_EPOCH).await.as_deref(),
            Some("1"),
            "{backend}"
        );
        assert_eq!(
            store.binge_holder_ref(41, ada).await.expect("ref"),
            None,
            "{backend}: the old refs go in the same write"
        );
        assert!(
            !store
                .merge_holder_refs(&wired(store.as_ref(), &refs("h_old")).await, 0)
                .await
                .expect("stale"),
            "{backend}: refs from before the change are refused"
        );
        assert_eq!(store.binge_holder_ref(41, ada).await.expect("ref"), None);
        assert!(store
            .merge_holder_refs(&wired(store.as_ref(), &refs("h_1")).await, 1)
            .await
            .expect("epoch 1"));
        assert!(!store
            .put_watch_sync_setting(true, 22)
            .await
            .expect("on again"));
        assert_eq!(
            store
                .binge_holder_ref(41, ada)
                .await
                .expect("ref")
                .as_deref(),
            Some("h_1"),
            "{backend}"
        );
        assert!(store.put_watch_sync_setting(false, 23).await.expect("off"));
        assert_eq!(
            setting(BINGE_WATCH_SYNC_EPOCH).await.as_deref(),
            Some("2"),
            "{backend}"
        );

        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        let cy = store.create_user("cy", "hash", false).await.expect("cy").id;
        for user in [bo, cy] {
            wire(store.as_ref(), user).await;
            assert!(store
                .binge_member_request(41, user, FROM, 30)
                .await
                .expect("asked"));
        }
        let join = BingePlanEvent::Join {
            plan_id: 41,
            from: FROM,
            invitation: None,
        };
        assert!(store
            .enqueue_plan_event(bo, show_id, &join, 31)
            .await
            .expect("join"));
        assert_eq!(
            store
                .binge_members_awaiting_activation(41)
                .await
                .expect("awaiting"),
            vec![],
            "{backend}: Curator does not have bo's join yet, and cy queued none"
        );
        deliver_rows(store.as_ref()).await;
        assert_eq!(
            store
                .binge_members_awaiting_activation(41)
                .await
                .expect("awaiting"),
            vec![member(41, bo, FROM, 30, BingeMemberState::Requested)],
            "{backend}"
        );
        assert!(
            !store
                .binge_member_confirm_active(41, cy, 50)
                .await
                .expect("cy"),
            "{backend}: no accepted join, no activation"
        );
        assert!(store
            .binge_member_confirm_active(41, bo, 50)
            .await
            .expect("active"));
        assert_eq!(
            store
                .binge_members_awaiting_activation(41)
                .await
                .expect("awaiting"),
            vec![],
            "{backend}"
        );
        // Bo leaves while a poll that read him as active is in flight: its
        // confirmation must not bring him back.
        assert!(store.binge_member_leave(41, bo).await.expect("leave"));
        assert!(
            !store
                .binge_member_confirm_active(41, bo, 50)
                .await
                .expect("late confirm"),
            "{backend}"
        );
        assert!(
            store
                .binge_members(41)
                .await
                .expect("members")
                .iter()
                .all(|member| member.user_id != bo),
            "{backend}: a member who left is not recreated"
        );
        assert!(store
            .enqueue_plan_event(cy, show_id, &join, 41)
            .await
            .expect("cy's join"));
        for entry in store.due_watched(50).await.expect("claim cy's join") {
            store
                .settle_watched(&OutboxEntry {
                    attempts: 1,
                    status: "failed".into(),
                    next_at: 0,
                    ..entry
                })
                .await
                .expect("reject cy's join");
        }
        assert_eq!(
            store
                .binge_members_awaiting_activation(41)
                .await
                .expect("awaiting"),
            vec![],
            "{backend}: Curator rejected cy's join, so cy is never read by id"
        );
        assert!(
            store.binge_cluster_ready().await.expect("ready"),
            "{backend}: no node lacks the binge capability"
        );
    })
    .await;
}

// ---------------------------------------------------------------------------
// Starting, joining, leaving, skipping and ending from cinema (PR4)
// ---------------------------------------------------------------------------

fn start_of<'a>(
    start_id: &'a str,
    user_id: i64,
    show_item: i64,
    invitations: &'a [(String, i64)],
    at: i64,
) -> BingeStartRequest<'a> {
    BingeStartRequest {
        start_id,
        user_id,
        show_item,
        from: FROM,
        invitations,
        at,
    }
}

/// Claim and settle with `status` every row there is (a person's rows are
/// claimed one at a time, in order), returning the bodies.
async fn settle_all(store: &dyn Store, status: &str) -> Vec<serde_json::Value> {
    let mut bodies = Vec::new();
    loop {
        let due = store.due_watched(50).await.expect("claim");
        if due.is_empty() {
            return bodies;
        }
        for entry in due {
            bodies.push(serde_json::from_str(&entry.payload).expect("body"));
            store
                .settle_watched(&OutboxEntry {
                    attempts: 1,
                    status: status.into(),
                    next_at: 0,
                    ..entry
                })
                .await
                .expect("settle");
        }
    }
}

/// A start counts as answered for its own sender and show once Curator took
/// it, not while a plan is open there, and never for a new account that got
/// a deleted sender's user id.
#[tokio::test]
async fn a_start_curator_took_is_answered_for_its_sender_alone() {
    for_each_backend(|store, backend| async move {
        let store = store.as_ref();
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let ada_wire = wire(store, ada).await;
        assert_ne!(ada_wire, wire(store, bo).await);
        let (show_id, _) = show(store, "Asked", Some(95_396)).await;
        let answered = |user, tmdb, imdb| async move {
            store
                .binge_start_answered(user, tmdb, imdb)
                .await
                .expect("read")
        };
        store
            .binge_start(&start_of("s_ada", ada, show_id, &[], 100))
            .await
            .expect("start");
        assert!(
            !answered(ada, Some(95_396), None).await,
            "{backend}: not sent yet"
        );
        settle_all(store, "ok").await;
        assert!(answered(ada, Some(95_396), None).await, "{backend}");
        assert!(
            !answered(bo, Some(95_396), None).await,
            "{backend}: someone else"
        );
        assert!(
            !answered(ada, Some(7), Some("tt7")).await,
            "{backend}: another show"
        );
        assert!(!answered(ada, None, None).await, "{backend}: no show");

        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 200)
            .await
            .expect("open");
        assert!(
            !answered(ada, Some(95_396), None).await,
            "{backend}: a plan is open"
        );
        store.replace_plan_shows(&[], 300).await.expect("gone");
        assert!(answered(ada, Some(95_396), None).await, "{backend}");

        store
            .replace_plan_shows(&[plan(42, Some(95_396), None)], 400)
            .await
            .expect("theirs");
        assert!(store
            .binge_member_activate(
                42,
                ada,
                BingeEpisode {
                    season: 1,
                    episode: 1
                },
                410
            )
            .await
            .expect("in"));
        store.binge_leave(ada, show_id, 420).await.expect("leave");
        store.replace_plan_shows(&[], 500).await.expect("gone");
        assert!(
            !answered(ada, Some(95_396), None).await,
            "{backend}: they left"
        );
        settle_all(store, "ok").await;
        assert!(
            !answered(ada, Some(95_396), None).await,
            "{backend}: they left"
        );
        // The poller finishes the first start, whose plan is over.
        let over = store.binge_starts_unplanned().await.expect("unplanned");
        assert_eq!(
            over.iter()
                .map(|start| (start.start_id.as_str(), start.tmdb))
                .collect::<Vec<_>>(),
            vec![("s_ada", Some(95_396))],
            "{backend}"
        );
        assert!(store.binge_start_over("s_ada").await.expect("over"));
        assert!(!store.binge_start_over("s_ada").await.expect("once"));
        assert_eq!(
            store
                .binge_start(&start_of("s_ada3", ada, show_id, &[], 600))
                .await
                .expect("asked again"),
            BingeStartOutcome::Started { invitations: 0 },
            "{backend}"
        );
        settle_all(store, "ok").await;
        assert!(
            answered(ada, Some(95_396), None).await,
            "{backend}: asked again since"
        );

        assert!(store.delete_user(ada).await.expect("delete"), "{backend}");
        let next = store.create_user("cy", "hash", false).await.expect("cy").id;
        wire(store, next).await;
        assert_eq!(next, ada, "{backend}: the id is reused");
        assert!(
            !answered(next, Some(95_396), None).await,
            "{backend}: not their request"
        );
    })
    .await;
}

/// A start queues the intent, the invitations it made (not the starter, not
/// someone missing, not a repeated id) and one `binge_start` counting
/// exactly those; once delivered and named by Curator as the plan's
/// requester, the starter becomes a requested member with the join marker,
/// and the show takes no second start.
#[tokio::test]
async fn a_start_counts_the_invitations_it_made_and_becomes_membership_once_named() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        let cy = store.create_user("cy", "hash", false).await.expect("cy").id;
        let ada_wire = wire(store.as_ref(), ada).await;
        wire(store.as_ref(), cy).await;
        let (show_id, _) = show(store.as_ref(), "Started", Some(95_396)).await;
        let invitations = vec![
            ("i_bo".to_owned(), bo),
            ("i_self".to_owned(), ada),
            ("i_gone".to_owned(), 9_999),
            ("i_bo".to_owned(), cy),
        ];
        assert_eq!(
            store
                .binge_start(&start_of("s_ada", ada, show_id, &invitations, 100))
                .await
                .expect("start"),
            BingeStartOutcome::Started { invitations: 1 },
            "{backend}"
        );
        assert_eq!(
            store
                .binge_start(&start_of("s_ada2", ada, show_id, &[], 101))
                .await
                .expect("again"),
            BingeStartOutcome::AlreadyStarting,
            "{backend}"
        );
        let intents = store.binge_start_intents(ada).await.expect("intents");
        assert_eq!(intents.len(), 1, "{backend}");
        assert!(!intents[0].settled && !intents[0].left, "{backend}");

        let bodies = settle_all(store.as_ref(), "ok").await;
        assert_eq!(bodies.len(), 1, "{backend}: {bodies:?}");
        assert_eq!(bodies[0]["event"], "binge_start", "{backend}");
        assert_eq!(bodies[0]["invitations"], 1, "{backend}");
        assert_eq!(bodies[0]["from"]["season"], 1, "{backend}");
        assert_eq!(bodies[0]["user_id"], ada_wire.as_str(), "{backend}");
        assert!(bodies[0].get("plan_id").is_none(), "{backend}");
        assert!(
            store.binge_start_intents(ada).await.expect("intents")[0].settled,
            "{backend}: delivery settles the intent"
        );

        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 200)
            .await
            .expect("mirror");
        assert_eq!(
            store
                .binge_start(&start_of("s_cy", cy, show_id, &[], 201))
                .await
                .expect("cy"),
            BingeStartOutcome::PlanExists,
            "{backend}"
        );
        store
            .binge_plan_set_requester(41, &ada_wire, 210)
            .await
            .expect("requester");
        assert_eq!(
            store
                .binge_start_intents_resolve(41, &ada_wire, 210)
                .await
                .expect("resolve"),
            1,
            "{backend}"
        );
        assert_eq!(
            store.binge_members(41).await.expect("members"),
            vec![member(41, ada, FROM, 100, BingeMemberState::Requested)],
            "{backend}"
        );
        assert_eq!(
            store
                .binge_members_awaiting_activation(41)
                .await
                .expect("awaiting")
                .len(),
            1,
            "{backend}: Curator has the starter, so the poller may name them"
        );
        assert!(store
            .binge_start_intents(ada)
            .await
            .expect("intents")
            .is_empty());
        let to_bo = store.binge_invitation_list_for(bo).await.expect("bo");
        assert_eq!(to_bo.len(), 1, "{backend}");
        assert_eq!(to_bo[0].plan_id, Some(41), "{backend}: bound to the plan");
        assert!(store
            .binge_invitation_list_for(cy)
            .await
            .expect("cy")
            .is_empty());
        assert_eq!(
            store.binge_invitations_sent(ada).await.expect("sent").len(),
            1,
            "{backend}"
        );
        assert!(store
            .binge_invitation_withdraw("i_bo", ada)
            .await
            .expect("withdraw"));
        assert!(!store
            .binge_invitation_withdraw("i_bo", ada)
            .await
            .expect("withdraw again"));
    })
    .await;
}

/// A start Curator refused opens no plan: the intent goes and its
/// invitations expire, so the person may start again.
#[tokio::test]
async fn a_failed_start_expires_its_invitations_and_frees_the_show() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        wire(store.as_ref(), ada).await;
        let (show_id, _) = show(store.as_ref(), "Refused", Some(95_396)).await;
        let invitations = vec![("i_bo".to_owned(), bo)];
        store
            .binge_start(&start_of("s1", ada, show_id, &invitations, 100))
            .await
            .expect("start");
        settle_all(store.as_ref(), "failed").await;
        assert!(store
            .binge_start_intents(ada)
            .await
            .expect("intents")
            .is_empty());
        assert!(
            store
                .binge_invitation_list_for(bo)
                .await
                .expect("bo")
                .is_empty(),
            "{backend}: the invitation expired"
        );
        assert_eq!(
            store
                .binge_start(&start_of("s2", ada, show_id, &[], 110))
                .await
                .expect("again"),
            BingeStartOutcome::Started { invitations: 0 },
            "{backend}"
        );
    })
    .await;
}

/// Withdrawing a start: one no drain claimed is dropped with its
/// invitations and nothing is sent; one Curator may have seen is kept,
/// marked left, and once the plan is known the poller leaves it by wire id
/// and makes no member.
#[tokio::test]
async fn withdrawing_a_start_follows_what_curator_may_have_seen() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        let ada_wire = wire(store.as_ref(), ada).await;
        let (show_id, _) = show(store.as_ref(), "Withdrawn", Some(95_396)).await;
        let invitations = vec![("i_bo".to_owned(), bo)];
        store
            .binge_start(&start_of("s1", ada, show_id, &invitations, 100))
            .await
            .expect("start");
        assert_eq!(
            store.binge_leave(ada, show_id, 101).await.expect("leave"),
            BingeLeaveOutcome::StartCancelled,
            "{backend}"
        );
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            0,
            "{backend}: the unsent start went"
        );
        assert!(store
            .binge_start_intents(ada)
            .await
            .expect("intents")
            .is_empty());
        assert!(store
            .binge_invitation_list_for(bo)
            .await
            .expect("bo")
            .is_empty());

        // Claimed by a drain: Curator may have it.
        store
            .binge_start(&start_of("s2", ada, show_id, &[], 110))
            .await
            .expect("start");
        let due = store.due_watched(50).await.expect("claim");
        assert_eq!(due.len(), 1, "{backend}");
        assert_eq!(
            store.binge_leave(ada, show_id, 111).await.expect("leave"),
            BingeLeaveOutcome::StartLeft,
            "{backend}"
        );
        for entry in due {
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
        let intents = store.binge_start_intents(ada).await.expect("intents");
        assert!(
            intents[0].settled && intents[0].left,
            "{backend}: {intents:?}"
        );
        assert_eq!(
            store.binge_leave(ada, show_id, 112).await.expect("leave"),
            BingeLeaveOutcome::NotMember,
            "{backend}: already withdrawn"
        );

        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 200)
            .await
            .expect("mirror");
        assert_eq!(
            store
                .binge_start_intents_resolve(41, &ada_wire, 200)
                .await
                .expect("resolve"),
            0,
            "{backend}: no member"
        );
        assert!(store.binge_members(41).await.expect("members").is_empty());
        assert!(store
            .binge_start_intents(ada)
            .await
            .expect("intents")
            .is_empty());
        assert_eq!(store.binge_leaving(ada).await.expect("leaving"), vec![41]);
        let bodies = settle_all(store.as_ref(), "ok").await;
        assert_eq!(bodies.len(), 1, "{backend}: {bodies:?}");
        assert_eq!(bodies[0]["event"], "binge_leave", "{backend}");
        assert_eq!(bodies[0]["plan_id"], 41, "{backend}");
        assert_eq!(bodies[0]["user_id"], ada_wire.as_str(), "{backend}");
        assert_eq!(bodies[0]["user"], "ada", "{backend}");
    })
    .await;
}

/// A deleted starter: a start Curator saw is detached from the user id
/// (which a new user may get) and still left by wire id; one it never saw
/// goes with the user.
#[tokio::test]
async fn deleting_a_starter_keeps_only_the_leave_curator_needs() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        let ada_wire = wire(store.as_ref(), ada).await;
        wire(store.as_ref(), bo).await;
        let (seen, _) = show(store.as_ref(), "Seen", Some(95_396)).await;
        let (unseen, _) = show(store.as_ref(), "Unseen", Some(1_399)).await;
        store
            .binge_start(&start_of("s_ada", ada, seen, &[], 100))
            .await
            .expect("ada starts");
        settle_all(store.as_ref(), "ok").await;
        store
            .binge_start(&start_of("s_bo", bo, unseen, &[], 110))
            .await
            .expect("bo starts");
        assert!(store.delete_user(ada).await.expect("delete ada"));
        assert!(store.delete_user(bo).await.expect("delete bo"));
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            0,
            "{backend}: bo's unsent start went with bo"
        );
        let reused = store
            .create_user("dee", "hash", false)
            .await
            .expect("dee")
            .id;
        wire(store.as_ref(), reused).await;
        assert!(store
            .binge_start_intents(reused)
            .await
            .expect("dee")
            .is_empty());

        store
            .replace_plan_shows(
                &[plan(41, Some(95_396), None), plan(42, Some(1_399), None)],
                200,
            )
            .await
            .expect("mirror");
        assert_eq!(
            store
                .binge_start_intents_resolve(41, &ada_wire, 200)
                .await
                .expect("resolve"),
            0,
            "{backend}"
        );
        assert!(store.binge_members(41).await.expect("members").is_empty());
        let bodies = settle_all(store.as_ref(), "ok").await;
        assert_eq!(bodies.len(), 1, "{backend}: {bodies:?}");
        assert_eq!(bodies[0]["event"], "binge_leave", "{backend}");
        assert_eq!(bodies[0]["user_id"], ada_wire.as_str(), "{backend}");
        assert!(bodies[0]["user"].is_null(), "{backend}");
    })
    .await;
}

/// Another person's plan opening on the show absorbs a start made before
/// the read that saw it; a later one waits.
#[tokio::test]
async fn another_plan_on_the_show_absorbs_earlier_starts_only() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        let cy = store.create_user("cy", "hash", false).await.expect("cy").id;
        let ada_wire = wire(store.as_ref(), ada).await;
        wire(store.as_ref(), bo).await;
        wire(store.as_ref(), cy).await;
        let (show_id, _) = show(store.as_ref(), "Raced", Some(95_396)).await;
        for (id, user, at) in [("s_ada", ada, 100), ("s_bo", bo, 101), ("s_cy", cy, 300)] {
            store
                .binge_start(&start_of(id, user, show_id, &[], at))
                .await
                .expect("start");
        }
        settle_all(store.as_ref(), "ok").await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 200)
            .await
            .expect("mirror");
        store
            .binge_start_intents_resolve(41, &ada_wire, 200)
            .await
            .expect("resolve");
        assert!(store.binge_start_intents(bo).await.expect("bo").is_empty());
        assert_eq!(
            store.binge_start_intents(cy).await.expect("cy").len(),
            1,
            "{backend}: started after the read"
        );
        assert_eq!(
            store
                .binge_start_intent_expire(300 + START_INTENT_TTL_SECS - 1)
                .await
                .expect("expire"),
            0,
            "{backend}"
        );
        assert_eq!(
            store
                .binge_start_intent_expire(300 + START_INTENT_TTL_SECS)
                .await
                .expect("expire"),
            1,
            "{backend}"
        );
    })
    .await;
}

/// Join asks the show's lowest open plan, keeps an active member active,
/// and needs an open plan; leave sends `binge_leave` only for a plan Curator
/// may have seen the person in and drops a join no drain claimed.
#[tokio::test]
async fn join_and_leave_follow_the_lowest_plan_and_what_curator_saw() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        wire(store.as_ref(), ada).await;
        wire(store.as_ref(), bo).await;
        let (show_id, _) = show(store.as_ref(), "Joined", Some(95_396)).await;
        assert_eq!(
            store
                .binge_join(ada, show_id, FROM, 10)
                .await
                .expect("join"),
            BingeJoinOutcome::NoOpenPlan,
            "{backend}: no plan yet"
        );
        assert_eq!(store.watched_outbox_counts().await.expect("counts").0, 0);
        store
            .replace_plan_shows(
                &[plan(42, Some(95_396), None), plan(41, Some(95_396), None)],
                20,
            )
            .await
            .expect("mirror");
        assert_eq!(
            store
                .binge_join(ada, show_id, FROM, 30)
                .await
                .expect("join"),
            BingeJoinOutcome::Asked { plan_id: 41 },
            "{backend}"
        );
        assert!(store
            .binge_member_activate(41, ada, FROM, 31)
            .await
            .expect("active"));
        let later = BingeEpisode {
            season: 2,
            episode: 3,
        };
        assert_eq!(
            store
                .binge_join(ada, show_id, later, 40)
                .await
                .expect("rejoin"),
            BingeJoinOutcome::Asked { plan_id: 41 }
        );
        let members = store.binge_members(41).await.expect("members");
        assert_eq!(members.len(), 1, "{backend}");
        assert_eq!(
            (members[0].state, members[0].from),
            (BingeMemberState::Active, later),
            "{backend}: never downgraded, and the new start point kept"
        );
        let joins = settle_all(store.as_ref(), "ok").await;
        assert_eq!(joins.len(), 2, "{backend}");
        assert!(joins
            .iter()
            .all(|b| b["event"] == "binge_join" && b["plan_id"] == 41));

        // bo asks and leaves before any drain claims the join.
        assert_eq!(
            store.binge_join(bo, show_id, FROM, 50).await.expect("bo"),
            BingeJoinOutcome::Asked { plan_id: 41 }
        );
        assert_eq!(
            store.binge_leave(bo, show_id, 51).await.expect("bo leaves"),
            BingeLeaveOutcome::Left { plans: 1 }
        );
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            0,
            "{backend}: nothing to tell Curator"
        );
        assert_eq!(
            store
                .binge_leave(ada, show_id, 60)
                .await
                .expect("ada leaves"),
            BingeLeaveOutcome::Left { plans: 1 }
        );
        assert_eq!(store.binge_leaving(ada).await.expect("leaving"), vec![41]);
        assert!(store.binge_members(41).await.expect("members").is_empty());
        let leaves = settle_all(store.as_ref(), "ok").await;
        assert_eq!(leaves.len(), 1, "{backend}");
        assert_eq!(leaves[0]["event"], "binge_leave");
        assert_eq!(
            store.binge_leave(ada, show_id, 70).await.expect("again"),
            BingeLeaveOutcome::NotMember
        );
    })
    .await;
}

/// *Skip this episode* is sent once, by an active member only, for a regular
/// episode; taking it back sends one `unwatched`, unless they watched it.
/// Ending says `admin` only when set.
#[tokio::test]
async fn a_skip_is_sent_once_by_an_active_member_and_end_names_an_admin() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        wire(store.as_ref(), ada).await;
        wire(store.as_ref(), bo).await;
        let (show_id, episode) = show(store.as_ref(), "Skipped", Some(95_396)).await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("mirror");
        assert!(store
            .binge_member_activate(41, ada, FROM, 20)
            .await
            .expect("ada"));
        assert!(store
            .binge_member_request(41, bo, FROM, 20)
            .await
            .expect("bo"));
        assert!(store.binge_skip(ada, episode, 30).await.expect("skip"));
        assert!(!store
            .binge_skip(ada, episode, 30)
            .await
            .expect("again, the same second"));
        assert!(
            !store.binge_skip(bo, episode, 32).await.expect("bo"),
            "{backend}: a requested member does not skip"
        );
        let bodies = settle_all(store.as_ref(), "ok").await;
        assert_eq!(bodies.len(), 1, "{backend}: {bodies:?}");
        assert_eq!(bodies[0]["event"], "skipped");
        assert_eq!(bodies[0]["kind"], "episode");
        assert_eq!(bodies[0]["season"], 1);
        assert_eq!(bodies[0]["episode"], 1);
        assert_eq!(bodies[0]["tmdb"], 95_396);
        assert!(store
            .binge_skip_clear(ada, episode, 33)
            .await
            .expect("clear"));
        assert!(!store
            .binge_skip_clear(ada, episode, 34)
            .await
            .expect("clear again"));
        let undone = settle_all(store.as_ref(), "ok").await;
        assert_eq!(undone.len(), 1, "{backend}: sent once: {undone:?}");
        assert_eq!(undone[0]["event"], "unwatched", "{backend}");
        assert_eq!(undone[0]["skip_undone"], true, "{backend}");
        assert!(bodies[0].get("skip_undone").is_none(), "{backend}");
        assert_eq!(undone[0]["episode"], 1, "{backend}");
        assert_eq!(undone[0]["user_id"], bodies[0]["user_id"], "{backend}");
        assert!(
            undone[0]["seq"].as_i64() > bodies[0]["seq"].as_i64(),
            "{backend}: newer than the skip it takes back"
        );

        // Once watched, the watch is what counts: taking the skip back must
        // not take the watch back with it.
        assert!(store.binge_skip(ada, episode, 35).await.expect("skip"));
        store
            .set_watched(ada, episode, true)
            .await
            .expect("watched");
        settle_all(store.as_ref(), "ok").await;
        assert!(store
            .binge_skip_clear(ada, episode, 37)
            .await
            .expect("clear a watched one"));
        assert_eq!(settle_all(store.as_ref(), "ok").await.len(), 0, "{backend}");

        for admin in [false, true] {
            assert!(store
                .enqueue_plan_event(
                    ada,
                    show_id,
                    &BingePlanEvent::End { plan_id: 41, admin },
                    40,
                )
                .await
                .expect("end"));
        }
        let ends = settle_all(store.as_ref(), "ok").await;
        assert_eq!(ends.len(), 2, "{backend}");
        assert!(ends[0].get("admin").is_none(), "{backend}");
        assert_eq!(ends[1]["admin"], true, "{backend}");
    })
    .await;
}

/// A skip belongs to the membership it was made in: after leaving and
/// joining again, skipping the same episode is new and is sent again.
#[tokio::test]
async fn a_skip_from_an_earlier_membership_is_sent_again_after_rejoining() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        wire(store.as_ref(), ada).await;
        let (show_id, episode) = show(store.as_ref(), "Reskipped", Some(95_396)).await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("mirror");
        assert!(store
            .binge_member_activate(41, ada, FROM, 20)
            .await
            .expect("ada"));
        assert!(store.binge_skip(ada, episode, 30).await.expect("skip"));
        assert_eq!(
            store.binge_leave(ada, show_id, 40).await.expect("leave"),
            BingeLeaveOutcome::Left { plans: 1 },
            "{backend}"
        );
        let first = settle_all(store.as_ref(), "ok").await;
        assert_eq!(
            first
                .iter()
                .map(|body| body["event"].as_str().unwrap_or_default().to_owned())
                .collect::<Vec<_>>(),
            ["skipped", "binge_leave"],
            "{backend}"
        );
        assert!(store
            .binge_member_activate(41, ada, FROM, 50)
            .await
            .expect("again"));
        assert!(
            store
                .binge_skip(ada, episode, 60)
                .await
                .expect("skip again"),
            "{backend}: new to this membership"
        );
        assert!(!store.binge_skip(ada, episode, 61).await.expect("repeat"));
        let again = settle_all(store.as_ref(), "ok").await;
        assert_eq!(again.len(), 1, "{backend}: {again:?}");
        assert_eq!(again[0]["event"], "skipped", "{backend}");
        assert_eq!(
            store.binge_skips(ada).await.expect("skips"),
            vec![(episode, 60)],
            "{backend}"
        );
    })
    .await;
}

/// A join while a withdrawn start still owes Curator its leave is refused:
/// the leave, sent once the plan is known, would undo it. Once the leave is
/// queued the join goes through.
#[tokio::test]
async fn a_join_waits_until_a_withdrawn_start_has_queued_its_leave() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let ada_wire = wire(store.as_ref(), ada).await;
        let (show_id, _) = show(store.as_ref(), "Rejoined", Some(95_396)).await;
        store
            .binge_start(&start_of("s1", ada, show_id, &[], 100))
            .await
            .expect("start");
        let due = store.due_watched(50).await.expect("claim");
        assert_eq!(due.len(), 1, "{backend}");
        assert_eq!(
            store.binge_leave(ada, show_id, 101).await.expect("leave"),
            BingeLeaveOutcome::StartLeft,
            "{backend}"
        );
        for entry in due {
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
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 200)
            .await
            .expect("mirror");
        assert_eq!(
            store
                .binge_join(ada, show_id, FROM, 201)
                .await
                .expect("join"),
            BingeJoinOutcome::Leaving,
            "{backend}"
        );
        assert!(store.binge_members(41).await.expect("members").is_empty());
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            0,
            "{backend}: no join queued"
        );
        store
            .binge_start_intents_resolve(41, &ada_wire, 210)
            .await
            .expect("resolve");
        assert_eq!(
            store
                .binge_join(ada, show_id, FROM, 211)
                .await
                .expect("join"),
            BingeJoinOutcome::Asked { plan_id: 41 },
            "{backend}"
        );
        let bodies = settle_all(store.as_ref(), "ok").await;
        assert_eq!(
            bodies
                .iter()
                .map(|body| body["event"].as_str().unwrap_or_default().to_owned())
                .collect::<Vec<_>>(),
            ["binge_leave", "binge_join"],
            "{backend}: the leave goes first"
        );
    })
    .await;
}

/// Another person's start that is still waiting to be sent is not absorbed
/// into a plan someone else started: Curator may still answer it. Once it
/// is delivered, it is.
#[tokio::test]
async fn absorbing_waits_for_another_persons_unsent_start() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        let ada_wire = wire(store.as_ref(), ada).await;
        wire(store.as_ref(), bo).await;
        let (show_id, _) = show(store.as_ref(), "Pending", Some(95_396)).await;
        store
            .binge_start(&start_of("s_ada", ada, show_id, &[], 100))
            .await
            .expect("ada starts");
        settle_all(store.as_ref(), "ok").await;
        store
            .binge_start(&start_of("s_bo", bo, show_id, &[], 150))
            .await
            .expect("bo starts");
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 200)
            .await
            .expect("mirror");
        store
            .binge_start_intents_resolve(41, &ada_wire, 200)
            .await
            .expect("resolve");
        assert_eq!(
            store.binge_start_intents(bo).await.expect("bo").len(),
            1,
            "{backend}: bo's start is still waiting to be sent"
        );
        settle_all(store.as_ref(), "ok").await;
        store
            .binge_start_intents_resolve(41, &ada_wire, 210)
            .await
            .expect("resolve");
        assert!(
            store.binge_start_intents(bo).await.expect("bo").is_empty(),
            "{backend}: absorbed once delivered"
        );
    })
    .await;
}

/// A plan the owner opened (no requester) absorbs every start on its show
/// that Curator already has, withdrawn ones included and with no
/// `binge_leave`, and expires their unbound invitations; a start still
/// waiting to be sent waits.
#[tokio::test]
async fn an_opened_plan_absorbs_delivered_starts_and_expires_their_invitations() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        let cy = store.create_user("cy", "hash", false).await.expect("cy").id;
        let dan = store
            .create_user("dan", "hash", false)
            .await
            .expect("dan")
            .id;
        for user in [ada, bo, cy, dan] {
            wire(store.as_ref(), user).await;
        }
        let (show_id, _) = show(store.as_ref(), "Opened", Some(95_396)).await;
        let invitations = vec![("i_cy".to_owned(), cy)];
        store
            .binge_start(&start_of("s_ada", ada, show_id, &invitations, 100))
            .await
            .expect("ada starts");
        store
            .binge_start(&start_of("s_dan", dan, show_id, &[], 110))
            .await
            .expect("dan starts");
        settle_all(store.as_ref(), "ok").await;
        store
            .binge_leave(dan, show_id, 120)
            .await
            .expect("dan withdraws");
        settle_all(store.as_ref(), "ok").await;
        store
            .binge_start(&start_of("s_bo", bo, show_id, &[], 150))
            .await
            .expect("bo starts");
        assert_eq!(
            store.binge_invitation_list_for(cy).await.expect("cy").len(),
            1,
            "{backend}"
        );
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 200)
            .await
            .expect("mirror");

        assert_eq!(
            store.binge_plan_opened(41, 200).await.expect("opened"),
            2,
            "{backend}: ada's and dan's starts"
        );
        assert!(store
            .binge_start_intents(ada)
            .await
            .expect("ada")
            .is_empty());
        assert!(store
            .binge_start_intents(dan)
            .await
            .expect("dan")
            .is_empty());
        assert!(
            store
                .binge_invitation_list_for(cy)
                .await
                .expect("cy")
                .is_empty(),
            "{backend}: no requester will ever bind ada's invitation"
        );
        assert_eq!(
            store.binge_start_intents(bo).await.expect("bo").len(),
            1,
            "{backend}: bo's start is still waiting to be sent"
        );
        // Curator made nobody a member: nothing leaves.
        let bodies = settle_all(store.as_ref(), "ok").await;
        assert!(
            bodies.iter().all(|body| body["event"] != "binge_leave"),
            "{backend}: {bodies:?}"
        );
        assert!(
            store.binge_members(41).await.expect("members").is_empty(),
            "{backend}"
        );
        assert_eq!(
            store.binge_plan_opened(41, 210).await.expect("opened"),
            1,
            "{backend}: bo's, once delivered"
        );
        assert!(store.binge_start_intents(bo).await.expect("bo").is_empty());
    })
    .await;
}

/// A row queued under a member's consent keeps it only while the person is
/// an active member of that plan.
#[tokio::test]
async fn member_consent_lasts_only_while_the_member_stays() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        wire(store.as_ref(), ada).await;
        let (show_id, episode) = show(store.as_ref(), "Consented", Some(95_396)).await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("mirror");
        assert!(store
            .binge_member_activate(41, ada, FROM, 20)
            .await
            .expect("ada"));
        store
            .put_progress(ada, episode, 60_000, Some(100_000))
            .await
            .expect("started");
        let due = store.due_watched(50).await.expect("claim");
        assert_eq!(due.len(), 1, "{backend}");
        assert_eq!(due[0].consent, "member", "{backend}");
        assert!(store
            .binge_member_consent_holds(due[0].id)
            .await
            .expect("holds"));
        store.binge_leave(ada, show_id, 30).await.expect("leave");
        assert!(
            !store
                .binge_member_consent_holds(due[0].id)
                .await
                .expect("holds"),
            "{backend}: left since"
        );
    })
    .await;
}

// ---------------------------------------------------------------------------
// Snapshots, holder refreshes and new-member history (PR5)
// ---------------------------------------------------------------------------

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64
}

/// Claim every due row, returning `(body, entry)` for those whose event is
/// `event`, and settle them all `ok`.
async fn take(store: &dyn Store, event: &str) -> Vec<(serde_json::Value, OutboxEntry)> {
    deliver_rows(store)
        .await
        .into_iter()
        .filter(|(body, _)| body["event"] == event)
        .collect()
}

/// One `binge_sync` per open plan with an active member, written in one
/// statement on both backends: each active member with a wire id, in wire
/// id order, with their latest `seq` and their state from `from` on. At
/// most one row per plan younger than 14 minutes; one that stopped being
/// true is dropped and the next enqueue replaces it; a clear (mid-upgrade)
/// deletes the pending ones; a plan that left takes its row with it.
#[tokio::test]
async fn a_snapshot_is_one_row_per_plan_rebuilt_when_it_stops_being_true() {
    for_each_backend(|store, backend| async move {
        let issuer = store.instance_id().await.expect("issuer");
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        let ada_wire = wire(store.as_ref(), ada).await;
        wire(store.as_ref(), bo).await;
        let (_, episode) = show(store.as_ref(), "Synced", Some(95_396)).await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("mirror");
        assert!(store
            .binge_member_activate(41, ada, FROM, 20)
            .await
            .expect("ada"));
        assert!(store
            .binge_member_request(41, bo, FROM, 20)
            .await
            .expect("bo asked"));
        let t0 = unix_now() - 2_000;
        assert_eq!(
            store.binge_sync_enqueue(t0).await.expect("first"),
            1,
            "{backend}"
        );
        assert_eq!(
            store.binge_sync_enqueue(t0).await.expect("again"),
            0,
            "{backend}: one row per plan"
        );
        assert_eq!(
            store.binge_sync_enqueue(t0 + 839).await.expect("young"),
            0,
            "{backend}: under 14 minutes old"
        );
        store
            .set_watched_tree(ada, episode, true)
            .await
            .expect("ada watched");
        let seq = take(store.as_ref(), "watched").await[0].0["seq"]
            .as_i64()
            .expect("seq");
        assert_eq!(
            store.binge_sync_enqueue(t0 + 840).await.expect("due"),
            1,
            "{backend}: the old row went, a new one came"
        );
        let mut due = store.due_watched(50).await.expect("claim");
        assert_eq!(due.len(), 1, "{backend}: {due:?}");
        let entry = due.remove(0);
        assert_eq!(
            entry.payload,
            format!(
                r#"{{"event":"binge_sync","plan_id":41,"at":{},"issuer":"{issuer}","members":[{{"user_id":"{ada_wire}","seq":{seq},"from":{{"season":1,"episode":1}},"watched":[[1,1]],"skipped":[],"in_progress":[]}}]}}"#,
                t0 + 840
            ),
            "{backend}"
        );
        assert_eq!(entry.user_ref, None, "{backend}");
        assert_eq!(entry.consent, "member", "{backend}");
        assert!(entry.plan_show, "{backend}");
        assert!(store.binge_sync_current(entry.id).await.expect("current"));

        store
            .set_watched_tree(ada, episode, false)
            .await
            .expect("ada unmarked");
        assert!(
            !store.binge_sync_current(entry.id).await.expect("current"),
            "{backend}: ada has a newer event"
        );
        assert!(
            store.binge_sync_drop(entry.id).await.expect("drop"),
            "{backend}: the stale row goes"
        );
        assert!(!store.binge_sync_drop(entry.id).await.expect("again"));
        assert_eq!(
            store.binge_sync_enqueue(t0 + 841).await.expect("rebuild"),
            1,
            "{backend}"
        );
        assert_eq!(
            store.binge_sync_clear().await.expect("clear"),
            1,
            "{backend}: mid-upgrade, pending snapshots go"
        );
        assert_eq!(
            store.binge_sync_enqueue(t0 + 841).await.expect("rebuild"),
            1,
            "{backend}"
        );
        let rebuilt = deliver_rows(store.as_ref())
            .await
            .into_iter()
            .filter(|(body, _)| body["event"] == "binge_sync")
            .collect::<Vec<_>>();
        assert_eq!(rebuilt.len(), 1, "{backend}: the stale row went");
        assert_ne!(rebuilt[0].1.id, entry.id, "{backend}");
        assert_eq!(
            rebuilt[0].0["members"][0]["watched"],
            serde_json::json!([]),
            "{backend}"
        );
        assert!(
            rebuilt[0].0["members"][0]["seq"].as_i64() > Some(seq),
            "{backend}"
        );

        assert!(store.binge_member_leave(41, ada).await.expect("left"));
        assert!(
            !store
                .binge_sync_current(rebuilt[0].1.id)
                .await
                .expect("current"),
            "{backend}: names someone who left"
        );
        assert_eq!(
            store.binge_sync_enqueue(t0 + 2_000).await.expect("none"),
            0,
            "{backend}: no active member, no snapshot"
        );
    })
    .await;
}

/// The holder reconcile queues a `holder` for an episode someone is
/// watching through that never had one (their ref came after they
/// started), and again once the last is a day old and their progress moved
/// since; never for an active member, and a repeat queues nothing. The body
/// is the trigger's: anonymous, in the person's lane.
#[tokio::test]
async fn the_holder_reconcile_catches_up_and_refreshes_a_day_old_hold() {
    for_each_backend(|store, backend| async move {
        store.instance_id().await.expect("issuer");
        let ash = store
            .create_user("ash", "hash", false)
            .await
            .expect("ash")
            .id;
        let cy = store.create_user("cy", "hash", false).await.expect("cy").id;
        wire(store.as_ref(), cy).await;
        let (_, episode) = show(store.as_ref(), "Held", Some(95_396)).await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("mirror");
        assert!(store
            .binge_member_activate(41, cy, FROM, 20)
            .await
            .expect("cy"));
        // Three days back, so every reconcile below, a day and two later,
        // is still in the past and the rows it queues are due now.
        let now = unix_now() - 3 * 86_400;
        for user in [ash, cy] {
            store
                .put_progress_at(user, episode, 60_000, Some(100_000), Some(now - 100))
                .await
                .expect("started");
        }
        deliver_rows(store.as_ref()).await;
        let refs = |user, plan_id, holder_ref: &str| BingeHolderRef {
            plan_id,
            user_id: user,
            holder_ref: holder_ref.into(),
        };
        assert!(store
            .merge_holder_refs(
                &wired(
                    store.as_ref(),
                    &[
                        refs(ash, 41, "h_ash"),
                        refs(cy, 41, "h_cy"),
                        refs(ash, 99, "h_gone")
                    ]
                )
                .await,
                0
            )
            .await
            .expect("merge"));
        let mut stored = store.binge_holder_refs().await.expect("refs");
        stored.sort_by_key(|r| r.user_id);
        assert_eq!(
            stored,
            vec![refs(ash, 41, "h_ash"), refs(cy, 41, "h_cy")],
            "{backend}: no ref for a plan that is not open"
        );

        assert_eq!(
            store.binge_holder_reconcile(now).await.expect("catch up"),
            1,
            "{backend}: ash's missing first holder, not cy (a member)"
        );
        assert_eq!(
            store.binge_holder_reconcile(now).await.expect("repeat"),
            0,
            "{backend}"
        );
        let mut due = store.due_watched(50).await.expect("claim");
        assert_eq!(due.len(), 1, "{backend}: {due:?}");
        let entry = due.remove(0);
        let body: serde_json::Value = serde_json::from_str(&entry.payload).expect("body");
        assert_eq!(body["event"], "holder", "{backend}");
        assert_eq!(body["holder_ref"], "h_ash", "{backend}");
        assert_eq!(body["finished"], false, "{backend}");
        assert_eq!(body["at"], now - 100, "{backend}");
        for absent in ["user", "user_id", "seq"] {
            assert!(body.get(absent).is_none(), "{backend}: {absent} in {body}");
        }
        assert_eq!(entry.user_ref, None, "{backend}");
        assert_eq!(entry.consent, "anonymous", "{backend}");
        // Settle the claimed row itself: a claimed row is not due again
        // until its claim lapses, and while it is pending it holds the
        // person's lane, so the refreshed holder below could not be claimed.
        store
            .settle_watched(&OutboxEntry {
                attempts: 1,
                status: "ok".into(),
                next_at: 0,
                ..entry
            })
            .await
            .expect("settle the catch-up");

        store
            .put_progress_at(ash, episode, 70_000, Some(100_000), Some(now - 50))
            .await
            .expect("a beat");
        assert_eq!(
            store
                .binge_holder_reconcile(now + 86_400 - 101)
                .await
                .expect("under a day"),
            0,
            "{backend}"
        );
        assert_eq!(
            store
                .binge_holder_reconcile(now + 86_400 - 100)
                .await
                .expect("a day old"),
            1,
            "{backend}"
        );
        let refreshed = take(store.as_ref(), "holder").await;
        assert_eq!(refreshed.len(), 1, "{backend}");
        assert_eq!(refreshed[0].0["at"], now - 50, "{backend}");
        assert_eq!(
            store
                .binge_holder_reconcile(now + 2 * 86_400)
                .await
                .expect("no progress since"),
            0,
            "{backend}: refreshed only while progress moves"
        );
    })
    .await;
}

/// A member who leaves part-way through an episode is a `holder` of it
/// before Curator reads the leave, so it is never free to go in between; an
/// episode they finished is not held, and the reconcile pass that follows
/// does not send the hold again.
#[tokio::test]
async fn leaving_part_way_through_queues_the_hold_ahead_of_the_leave() {
    for_each_backend(|store, backend| async move {
        store.instance_id().await.expect("issuer");
        let cy = store.create_user("cy", "hash", false).await.expect("cy").id;
        let di = store.create_user("di", "hash", false).await.expect("di").id;
        wire(store.as_ref(), cy).await;
        wire(store.as_ref(), di).await;
        let (show_id, episode) = show(store.as_ref(), "Left", Some(95_396)).await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("mirror");
        let refs = [(cy, "h_cy"), (di, "h_di")].map(|(user_id, r)| BingeHolderRef {
            plan_id: 41,
            user_id,
            holder_ref: r.into(),
        });
        assert!(store
            .merge_holder_refs(&wired(store.as_ref(), &refs).await, 0)
            .await
            .expect("refs"));
        let now = unix_now() - 100;
        for user in [cy, di] {
            assert!(store
                .binge_member_activate(41, user, FROM, 20)
                .await
                .expect("member"));
            store
                .put_progress_at(user, episode, 60_000, Some(100_000), Some(now - 50))
                .await
                .expect("started");
        }
        store
            .set_watched(di, episode, true)
            .await
            .expect("finished");
        settle_all(store.as_ref(), "ok").await;

        for (user, want) in [
            (cy, vec!["holder", "binge_leave"]),
            (di, vec!["binge_leave"]),
        ] {
            assert_eq!(
                store.binge_leave(user, show_id, now).await.expect("leave"),
                BingeLeaveOutcome::Left { plans: 1 },
                "{backend}"
            );
            let bodies = settle_all(store.as_ref(), "ok").await;
            let events: Vec<_> = bodies
                .iter()
                .map(|body| body["event"].as_str().unwrap_or_default())
                .collect();
            assert_eq!(events, want, "{backend}: {bodies:?}");
            if user == cy {
                assert_eq!(bodies[0]["holder_ref"], "h_cy", "{backend}");
                assert_eq!(bodies[0]["finished"], false, "{backend}");
                assert_eq!(bodies[0]["episode"], 1, "{backend}");
                assert!(bodies[0].get("user_id").is_none(), "{backend}: anonymous");
            }
        }
        assert_eq!(
            store.binge_holder_reconcile(now).await.expect("reconcile"),
            0,
            "{backend}: already sent"
        );
    })
    .await;
}

/// When a requested member becomes active, what they had already watched
/// on the plan's show from their `from` on is queued as `watched` events
/// under their consent, each with the next `seq`, in the same transaction;
/// a confirmation that activates nothing queues nothing.
#[tokio::test]
async fn activation_queues_the_new_members_history() {
    for_each_backend(|store, backend| async move {
        store.instance_id().await.expect("issuer");
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        wire(store.as_ref(), bo).await;
        let (show_id, episode) = show(store.as_ref(), "History", Some(95_396)).await;
        store
            .set_watched_tree(bo, episode, true)
            .await
            .expect("watched before joining");
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            0,
            "{backend}: nothing sent without consent"
        );
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("mirror");
        assert!(store
            .binge_member_request(41, bo, FROM, 30)
            .await
            .expect("asked"));
        let join = BingePlanEvent::Join {
            plan_id: 41,
            from: FROM,
            invitation: None,
        };
        assert!(store
            .enqueue_plan_event(bo, show_id, &join, 31)
            .await
            .expect("join"));
        let join_seq = take(store.as_ref(), "binge_join").await[0].0["seq"]
            .as_i64()
            .expect("join seq");
        assert!(store
            .binge_member_confirm_active(41, bo, 40)
            .await
            .expect("active"));
        let history = deliver_rows(store.as_ref()).await;
        assert_eq!(history.len(), 1, "{backend}: {history:?}");
        let (body, entry) = &history[0];
        assert_eq!(body["event"], "watched", "{backend}");
        assert_eq!(body["source"], "mark", "{backend}");
        assert_eq!(
            (body["season"].as_i64(), body["episode"].as_i64()),
            (Some(1), Some(1))
        );
        assert_eq!(entry.consent, "member", "{backend}");
        assert!(entry.plan_show, "{backend}");
        assert!(
            body["seq"].as_i64().expect("seq") > join_seq,
            "{backend}: after the join"
        );
        assert!(
            !store
                .binge_member_confirm_active(41, bo, 41)
                .await
                .expect("again"),
            "{backend}"
        );
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            0,
            "{backend}: queued once"
        );
    })
    .await;
}

/// A holder ref is stored only under the wire id it was computed from
/// while that is the user's live one: a ref computed for someone else's
/// wire id, or for a user deleted since (whose local id a new user may
/// get), never lands, and never overwrites the right one.
#[tokio::test]
async fn a_holder_ref_lands_only_on_the_wire_id_it_was_computed_for() {
    for_each_backend(|store, backend| async move {
        let ada = store
            .create_user("ada", "hash", false)
            .await
            .expect("ada")
            .id;
        let bo = store.create_user("bo", "hash", false).await.expect("bo").id;
        let ada_wire = wire(store.as_ref(), ada).await;
        let bo_wire = wire(store.as_ref(), bo).await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("mirror");
        let wired = |holder_ref: &str, wire_id: &str| {
            vec![WiredHolderRef {
                holder: BingeHolderRef {
                    plan_id: 41,
                    user_id: ada,
                    holder_ref: holder_ref.into(),
                },
                wire_id: wire_id.into(),
            }]
        };
        assert!(store
            .merge_holder_refs(&wired("h_other", &bo_wire), 0)
            .await
            .expect("other wire"));
        assert_eq!(
            store.binge_holder_ref(41, ada).await.expect("ref"),
            None,
            "{backend}: not ada's wire id"
        );
        assert!(store
            .merge_holder_refs(&wired("h_ada", &ada_wire), 0)
            .await
            .expect("ada's wire"));
        assert!(store
            .merge_holder_refs(&wired("h_stale", &bo_wire), 0)
            .await
            .expect("stale"));
        assert_eq!(
            store
                .binge_holder_ref(41, ada)
                .await
                .expect("ref")
                .as_deref(),
            Some("h_ada"),
            "{backend}: a ref for another wire id does not overwrite"
        );
        assert!(store.delete_user(ada).await.expect("delete"));
        assert!(store
            .merge_holder_refs(&wired("h_ada", &ada_wire), 0)
            .await
            .expect("deleted user"));
        assert_eq!(
            store.binge_holder_refs().await.expect("refs"),
            vec![],
            "{backend}: nothing for a deleted user's wire id"
        );
    })
    .await;
}

/// A show with the given TMDB id and one episode per `(season, episode)`
/// numbering, each under a season item of its number (season 1 when it
/// has none): `(show, episodes)` in the order given.
async fn numbered_show(
    store: &dyn Store,
    title: &str,
    tmdb: i64,
    numbering: &[(Option<i32>, Option<i32>)],
) -> (i64, Vec<i64>) {
    let library = store
        .create_library(&NewLibrary {
            name: format!("Binge {title}"),
            kind: LibraryKind::Shows,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = |kind, parent_id, season, episode, title: String| NewItem {
        library_id: library.id,
        kind,
        parent_id,
        title,
        year: None,
        season_number: season,
        episode_number: episode,
    };
    let show = store
        .insert_item(&item(ItemKind::Show, None, None, None, title.into()))
        .await
        .expect("show");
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
    let mut seasons = std::collections::BTreeMap::new();
    let mut episodes = Vec::new();
    for (index, &(season_number, episode_number)) in numbering.iter().enumerate() {
        let number = season_number.unwrap_or(1);
        let season = match seasons.get(&number) {
            Some(&season) => season,
            None => {
                let season = store
                    .insert_item(&item(
                        ItemKind::Season,
                        Some(show),
                        Some(number),
                        None,
                        format!("S{number}"),
                    ))
                    .await
                    .expect("season");
                seasons.insert(number, season);
                season
            }
        };
        episodes.push(
            store
                .insert_item(&item(
                    ItemKind::Episode,
                    Some(season),
                    season_number,
                    episode_number,
                    format!("Episode {index}"),
                ))
                .await
                .expect("episode"),
        );
    }
    (show, episodes)
}

/// Curator refuses a `holder` whose season or episode is below 1 (a
/// special, season 0, never enters a plan; ADR 0033 §3) with a 400, so the
/// watch triggers queue none: someone outside the plan who watches a
/// special, or an episode with no number, on the plan's show sends
/// nothing, while the same person's regular episode still sends its
/// `holder` at `started` and `watched`. No hold is recorded for the others,
/// so the refresh never picks them up either.
#[tokio::test]
async fn a_special_watched_by_a_non_member_queues_no_holder() {
    for_each_backend(|store, backend| async move {
        store.instance_id().await.expect("issuer");
        let ash = store
            .create_user("ash", "hash", false)
            .await
            .expect("ash")
            .id;
        let (_, episodes) = numbered_show(
            store.as_ref(),
            "Specials",
            95_396,
            &[(Some(0), Some(1)), (Some(1), None), (Some(1), Some(1))],
        )
        .await;
        let [special, unnumbered, regular] = episodes[..] else {
            unreachable!()
        };
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("plan");
        store
            .merge_holder_refs(
                &wired(
                    store.as_ref(),
                    &[BingeHolderRef {
                        plan_id: 41,
                        user_id: ash,
                        holder_ref: "h_ash".into(),
                    }],
                )
                .await,
                0,
            )
            .await
            .expect("holder refs");

        for item in [special, unnumbered] {
            for position in [60_000, 96_000] {
                store
                    .put_progress(ash, item, position, Some(100_000))
                    .await
                    .expect("progress");
            }
        }
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            0,
            "{backend}: a holder was queued for a special or an unnumbered episode"
        );
        // Started again and left in progress: still nothing to refresh.
        for item in [special, unnumbered] {
            store
                .put_progress(ash, item, 1_000, Some(100_000))
                .await
                .expect("rewatch");
            store
                .put_progress(ash, item, 60_000, Some(100_000))
                .await
                .expect("restarted");
        }
        assert_eq!(
            store
                .binge_holder_reconcile(unix_now() + 2 * 86_400)
                .await
                .expect("refresh"),
            0,
            "{backend}: the refresh queued a holder for a special"
        );

        for position in [60_000, 96_000] {
            store
                .put_progress(ash, regular, position, Some(100_000))
                .await
                .expect("progress");
        }
        let sent = deliver_rows(store.as_ref()).await;
        assert_eq!(
            shape(&sent),
            vec![
                row("holder:false", "h_ash", "anonymous", true),
                row("holder:true", "h_ash", "anonymous", true),
            ],
            "{backend}: the regular episode still holds"
        );
        for (body, _) in &sent {
            assert_eq!(
                (body["season"].as_i64(), body["episode"].as_i64()),
                (Some(1), Some(1)),
                "{backend}: {body}"
            );
        }
    })
    .await;
}

/// The holder refresh applies the trigger's rule: a special or an
/// unnumbered episode someone outside the plan is watching through, with no
/// `holder` yet (they started before their ref existed), is never caught
/// up, while a regular episode in the same state is.
#[tokio::test]
async fn the_holder_refresh_skips_specials() {
    for_each_backend(|store, backend| async move {
        store.instance_id().await.expect("issuer");
        let ash = store
            .create_user("ash", "hash", false)
            .await
            .expect("ash")
            .id;
        let (_, episodes) = numbered_show(
            store.as_ref(),
            "Refresh",
            95_396,
            &[(Some(0), Some(2)), (Some(1), None), (Some(1), Some(3))],
        )
        .await;
        store
            .replace_plan_shows(&[plan(41, Some(95_396), None)], 10)
            .await
            .expect("plan");
        let now = unix_now();
        for &item in &episodes {
            store
                .put_progress_at(ash, item, 60_000, Some(100_000), Some(now - 100))
                .await
                .expect("started before the ref");
        }
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts").0,
            0,
            "{backend}: no ref yet, no holder"
        );
        store
            .merge_holder_refs(
                &wired(
                    store.as_ref(),
                    &[BingeHolderRef {
                        plan_id: 41,
                        user_id: ash,
                        holder_ref: "h_ash".into(),
                    }],
                )
                .await,
                0,
            )
            .await
            .expect("holder refs");

        assert_eq!(
            store.binge_holder_reconcile(now).await.expect("catch up"),
            1,
            "{backend}: only the regular episode is caught up"
        );
        let held = take(store.as_ref(), "holder").await;
        assert_eq!(held.len(), 1, "{backend}: {held:?}");
        assert_eq!(
            (held[0].0["season"].as_i64(), held[0].0["episode"].as_i64()),
            (Some(1), Some(3)),
            "{backend}"
        );
        assert_eq!(
            store
                .binge_holder_reconcile(now + 2 * 86_400)
                .await
                .expect("repeat"),
            0,
            "{backend}: a special is never refreshed later"
        );
    })
    .await;
}
