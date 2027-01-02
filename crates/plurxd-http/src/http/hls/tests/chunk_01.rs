/// The release class comes from the durable recipe, so a remote owner, an
/// idempotent replay and an owner takeover all read the answer the create
/// wrote — and a recipe an older node wrote, which carries no transport
/// at all, reads as conservative.
#[test]
fn seek_scratch_release_class_comes_from_the_durable_recipe() {
    use plurx_core::domain::MediaSessionRoute;

    fn route_with(recipe: serde_json::Value) -> MediaSessionRoute {
        MediaSessionRoute {
            incarnation_id: "i".to_owned(),
            session_id: "s".to_owned(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 },
            playback_id: "p".to_owned(),
            request_fingerprint: "f".to_owned(),
            owner_node_id: "n".to_owned(),
            owner_epoch: 1,
            lease_expires_at_ms: 0,
            state: "active".to_owned(),
            recipe_json: recipe.to_string(),
            response_json: "{}".to_owned(),
            produced_playable_through_ms: 0,
            fetched_through_ms: 0,
            media_origin_ms: 0,
            media_sequence: 0,
            discontinuity_sequence: 0,
            updated_at_ms: 0,
            recovery_epoch: String::new(),
            terminal_reason: None,
            publication_ready_at_ms: 0,
            drain_deadline_ms: None,
        }
    }

    let recipe = |transport: Option<&str>| {
        let mut request = serde_json::json!({
            "file_id": 1,
            "playback_id": "p",
            "request_id": "i",
            "control_sequence": serde_json::Value::Null,
            "automatic": false,
            "previous_session_id": serde_json::Value::Null,
            "reopen_reason": serde_json::Value::Null,
            // `SessionKind` is internally tagged on its own `kind`.
            "kind": {"kind": "copy", "aac": false, "preserve_dolby_vision": false,
                     "convert_dolby_vision": false},
            "start_seconds": 0.0,
            "audio_index": serde_json::Value::Null,
            "subtitle_burn": serde_json::Value::Null,
            "audio_offset_ms": 0,
            "hdr10": false,
            "presentation": "vod",
        });
        if let Some(transport) = transport {
            request["transport"] = transport.into();
        }
        serde_json::json!({
            "protocol_version": 1,
            "incarnation_id": "i",
            "user_id": 1,
            "source_size": 1,
            "source_mtime": 1,
            "request": request,
        })
    };

    assert_eq!(
        exact_release_class(&route_with(recipe(Some("hlsjs")))),
        crate::transcode::ReleaseClass::HlsJs
    );
    assert_eq!(
        exact_release_class(&route_with(recipe(Some("native")))),
        crate::transcode::ReleaseClass::Conservative
    );
    assert_eq!(
        exact_release_class(&route_with(recipe(None))),
        crate::transcode::ReleaseClass::Conservative,
        "a recipe from before this field keeps the original promise"
    );
    assert_eq!(
        exact_release_class(&route_with(serde_json::json!({"not": "a recipe"}))),
        crate::transcode::ReleaseClass::Conservative,
        "an unreadable recipe shortens nothing"
    );
}

/// A deliberate new play mints a budget; every continuation inherits one.
///
/// The whole decoder-recovery budget rests on this one expression. Mint on
/// a continuation and a viewer whose file cannot be decoded gets a fresh
/// automatic retry after every reopen, seek and track change — an
/// unbounded loop against a decoder that will never succeed, which is the
/// outcome the ledger was built to make impossible.
#[test]
fn a_new_play_mints_a_budget_and_every_continuation_inherits_one() {
    use plurx_core::domain::MediaSessionRoute;

    let route = |recovery_epoch: &str| MediaSessionRoute {
        recovery_epoch: recovery_epoch.to_owned(),
        drain_deadline_ms: None,
        incarnation_id: "inc".to_owned(),
        session_id: "sess".to_owned(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 },
        playback_id: "playback".to_owned(),
        request_fingerprint: "f".repeat(64),
        owner_node_id: "node".to_owned(),
        owner_epoch: 1,
        lease_expires_at_ms: 0,
        state: "active".to_owned(),
        terminal_reason: None,
        publication_ready_at_ms: 0,
        recipe_json: "{}".to_owned(),
        response_json: "{}".to_owned(),
        produced_playable_through_ms: 0,
        fetched_through_ms: 0,
        media_origin_ms: 0,
        media_sequence: 0,
        discontinuity_sequence: 0,
        updated_at_ms: 0,
    };

    // No predecessor: the playback pointer named nobody, so this is a
    // deliberate new play and it gets one budget.
    let minted = super::recovery_epoch_for(None);
    assert!(
        uuid::Uuid::parse_str(&minted).is_ok(),
        "a minted epoch is server-owned and unguessable, never derived \
             from anything a client sends"
    );
    assert_ne!(
        minted,
        super::recovery_epoch_for(None),
        "two deliberate plays are two budgets"
    );

    // A predecessor: this continues a playback that already has one.
    assert_eq!(
        super::recovery_epoch_for(Some(&route("epoch-one"))),
        "epoch-one",
        "a continuation spends the budget it already has"
    );

    // A predecessor from before the column existed. Inherited as empty —
    // no budget — rather than minted. Minting here would give every
    // continuation of a pre-upgrade session a fresh allowance, which is
    // the failure this prevents arriving through an upgrade.
    assert_eq!(
        super::recovery_epoch_for(Some(&route(""))),
        "",
        "a session that never had a budget does not gain one by continuing"
    );
}

/// `hls.rs` and every product child of `http/hls/`, in the parent's marker
/// order: what the source scans in this module read.
///
/// The texts are compiled in, so a scan reads exactly the code under test,
/// and the list is checked against the directory on every call: a child
/// added to `http/hls/` without being listed here fails each scan instead
/// of going unread by it. Test children (`tests.rs`, `tests/`) quote
/// production code as literals and are not product sources.
const HLS_PRODUCT_SOURCES: [(&str, &str); 28] = [
    ("../hls.rs", include_str!("../../hls.rs")),
    ("hooks.rs", include_str!("../hooks.rs")),
    ("session_guard.rs", include_str!("../session_guard.rs")),
    ("create.rs", include_str!("../create.rs")),
    (
        "create/adaptive_retry.rs",
        include_str!("../create/adaptive_retry.rs"),
    ),
    ("relay.rs", include_str!("../relay.rs")),
    ("release.rs", include_str!("../release.rs")),
    ("control.rs", include_str!("../control.rs")),
    (
        "control/terminal_memory.rs",
        include_str!("../control/terminal_memory.rs"),
    ),
    ("preparation.rs", include_str!("../preparation.rs")),
    ("status.rs", include_str!("../status.rs")),
    ("response.rs", include_str!("../response.rs")),
    ("playlist.rs", include_str!("../playlist.rs")),
    (
        "subtitle_playlist.rs",
        include_str!("../subtitle_playlist.rs"),
    ),
    ("context.rs", include_str!("../context.rs")),
    ("segment.rs", include_str!("../segment.rs")),
    ("quality_control.rs", include_str!("../quality_control.rs")),
    (
        "quality_schedule.rs",
        include_str!("../quality_schedule.rs"),
    ),
    (
        "candidate_recovery.rs",
        include_str!("../candidate_recovery.rs"),
    ),
    ("link_receipts.rs", include_str!("../link_receipts.rs")),
    ("speaker_atmos.rs", include_str!("../speaker_atmos.rs")),
    ("prepared_link.rs", include_str!("../prepared_link.rs")),
    (
        "processed_upgrade.rs",
        include_str!("../processed_upgrade.rs"),
    ),
    (
        "processed_upgrade_qualification.rs",
        include_str!("../processed_upgrade_qualification.rs"),
    ),
    ("retain_output.rs", include_str!("../retain_output.rs")),
    ("fence.rs", include_str!("../fence.rs")),
    ("start_plan.rs", include_str!("../start_plan.rs")),
    (
        "source_start_rehearsal_plan.rs",
        include_str!("../source_start_rehearsal_plan.rs"),
    ),
];

mod source_inventory {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/support/rust_source_inventory.rs"
    ));
}

fn hls_product_source() -> String {
    let hls = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/http/hls");
    let parent = hls.with_extension("rs");
    // The crate root includes the media session fixtures under cfg(test).
    // Follow those edges too, so undeclared HLS files still fail this audit.
    let crate_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
    let on_disk: std::collections::BTreeSet<String> =
        source_inventory::production_files(&hls, &[&parent, &crate_root])
            .into_iter()
            .map(|path| {
                path.strip_prefix(&hls)
                    .expect("module under http/hls")
                    .to_str()
                    .expect("UTF-8 module path")
                    .replace('\\', "/")
            })
            .collect();
    let listed: std::collections::BTreeSet<String> = HLS_PRODUCT_SOURCES[1..]
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    assert_eq!(
        listed, on_disk,
        "every product child of http/hls/ must be listed in HLS_PRODUCT_SOURCES, \
             or the source scans do not read it"
    );
    HLS_PRODUCT_SOURCES.iter().map(|(_, text)| *text).collect()
}

/// One start mints one epoch, and the session and the durable row get the
/// same one.
///
/// `recovery_epoch_for` is deliberately not pure: with no predecessor it
/// draws a fresh UUID, and the test above asserts that two calls differ.
/// That makes "call it where each value is needed" — which reads as the
/// careful choice, and which this file's own comment used to recommend —
/// the way to give one new play two budgets: the live session believes in
/// an epoch that reaches no durable row, and the next continuation
/// inherits the other and finds it unspent. One automatic recovery per
/// attempt against a file that cannot be decoded is the loop the ledger
/// exists to close, so this is pinned rather than left to review.
///
/// A control-flow property of one `async fn` that needs a store, a
/// transcode manager and an authenticated owner to reach, so nothing
/// executes it. Pinned where it lives, like the reservation above.
#[test]
fn one_start_mints_one_recovery_epoch_for_both_the_session_and_the_row() {
    // The production half only: this module's own text contains every
    // literal it asserts about, so counting the whole file counts the
    // test. That used to need a split at `\nmod tests {`; since the tests
    // moved out of `hls.rs` into this directory, the file *is* the
    // production half and the split has nothing to find — it returned
    // `None` and this `expect` panicked. Read the file whole instead.
    let source = hls_product_source();
    assert_eq!(
        source
            .matches("recovery_epoch_for(activation_predecessor.as_ref())")
            .count(),
        1,
        "the epoch is minted once per start; a second call mints a second budget"
    );
    assert!(
        source
            .contains("let recovery_epoch = recovery_epoch_for(activation_predecessor.as_ref());"),
        "the one mint is bound to a local"
    );
    let after_mint = source
        .split_once("let recovery_epoch = recovery_epoch_for(activation_predecessor.as_ref());")
        .expect("the mint")
        .1;
    assert!(
        after_mint.contains("recovery_epoch: recovery_epoch.clone(),"),
        "the session identity and the activation both read that local"
    );
    assert_eq!(
        after_mint
            .matches("recovery_epoch: recovery_epoch.clone(),")
            .count(),
        2,
        "worker identity and activation share the one epoch; the create mints no \
             processed-qualification identity (plan ruling 3)"
    );
    // And the mint precedes placement, because the session that carries it
    // is built by the task the placement loop spawns.
    let placement = source
        .find("let mut start_task = crate::media_pool::spawn_create_worker(async move {")
        .expect("the placement task");
    let mint = source
        .find("let recovery_epoch = recovery_epoch_for(activation_predecessor.as_ref());")
        .expect("the mint");
    assert!(
        mint < placement,
        "a mint after placement cannot reach the session placement starts"
    );
}

/// Processed Dolby Vision / HDR10-E is an upgrade after the first frame,
/// never work before it (plan ruling 3). The create resolves the ordinary
/// plan only: no processed trial, no `processed_qualification` phase in its
/// ledger, and an applicable upgrade only *registered* for the session's
/// first frame, after activation. The request-only gates the create does
/// run can decline with a reason on the plan notes, never refuse the start.
/// A dispatch that degrades a processed request (none should reach one now)
/// still answers the ordinary request it carries.
#[test]
fn the_create_runs_no_processed_work_before_the_first_frame() {
    let source = hls_product_source();
    assert!(
        !source.contains("mark_create_phase(\"processed_qualification\")"),
        "the create phase ledger has no processed_qualification phase"
    );
    // The trial runs only in processed_upgrade.rs, after a first frame.
    let create = include_str!("../create.rs");
    assert!(
        !create.contains(".prepare_processed_upgrade(")
            && !source.contains(".prepare_processed_hdr10("),
        "the create never runs the processed trial"
    );
    assert!(include_str!("../processed_upgrade.rs").contains(".prepare_processed_upgrade("));
    let gates = create
        .split_once("let processed_upgrade_applies = if ")
        .expect("the create's processed gates")
        .1
        .split_once("let advertise_control")
        .expect("the gates end before control advertisement")
        .0;
    assert!(
        !gates.contains("ApiError::") && !gates.contains(".await"),
        "the gates are synchronous and cannot refuse the ordinary start: {gates}"
    );
    assert_eq!(
        gates
            .matches("plan_notes.push(processing_declined_note(")
            .count(),
        1,
        "a declined upgrade leaves its reason on the start it answers"
    );
    let registration = create
        .split_once("if published_route.owner_node_id == state.node_id {")
        .expect("the owner-local activation tail")
        .1;
    assert!(
        registration
            .split_once("Ok(FundedStartReply {")
            .expect("the answer")
            .0
            .contains("super::processed_upgrade::register("),
        "an applicable upgrade waits for the first frame on the owning node"
    );
    let degraded = source
        .split_once("crate::media_pool::mark_create_phase(\"dispatch\");")
        .expect("the completed dispatch phase")
        .1
        .split_once("    if owner_node_id == state.node_id {")
        .expect("the activation that follows dispatch")
        .0;
    assert!(
        degraded.contains("local_serving_generation, degraded_processing)) = started"),
        "the worker result carries its degrade reason"
    );
    assert!(degraded.contains("if let Some(reason) = degraded_processing {"));
    for restored in [
        "plan_notes.push(processing_declined_note(&reason));",
        "request = ordinary;",
        "link_source_binding = ordinary_link_source_binding.take();",
        "remote_request.candidate_catalog =",
        "remote_request.candidate_id = request",
        "remote_request.request = worker_request;",
    ] {
        assert!(
            degraded.contains(restored),
            "a degraded dispatch answers and records the ordinary request: {restored}"
        );
    }
    assert_eq!(
        super::create::processing_declined_note("the graph expired"),
        "Dolby Vision processing declined: the graph expired"
    );
}

/// A declined enhancement leaves ordinary playback in place. The trial now
/// runs after the first frame; its decline and staging outcomes carry their
/// reasons on the upgrade run instead of the original HTTP start.
#[test]
fn a_processed_candidate_that_cannot_be_adopted_or_consumed_degrades_with_its_reason() {
    let source = include_str!("../processed_upgrade.rs");
    let trial = source
        .split_once("let trial = match trial {")
        .expect("processed trial result")
        .1
        .split_once("let crate::transcode::ProcessedUpgradeTrial")
        .expect("only a successful trial supplies the prepared output")
        .0;
    assert!(trial.contains("run.skipped(&reason);"));
    assert!(trial.contains("return \"declined\";"));
    assert!(trial.contains("the ordinary session keeps playing"));

    let catalog = source
        .split_once("let Some(context) = processed.candidate_context.as_deref().cloned() else {")
        .expect("processed candidate context must still be current")
        .1
        .split_once("state.transcode.remember_processed_candidate(&processed);")
        .expect("retain only a candidate with current context and catalogue adoption")
        .0;
    assert!(catalog.contains(
        "run.skipped(\"the verified processing recipe has no current candidate context\");"
    ));
    assert!(catalog.contains("if let Err(reason) = upserted {"));
    assert!(catalog.contains("run.skipped(reason);"));
    assert!(catalog.contains("return \"admission_refused\";"));

    let staging = source
        .split_once("pub(super) fn finish_staging(")
        .expect("staging outcome reports the upgrade result")
        .1
        .split_once("fn wait_again(")
        .expect("staging outcome is separate from retry")
        .0;
    assert!(staging.contains("PreparationStageOutcome::Refused(_)"));
    assert!(staging
        .contains("the verified reconstruction could not be staged for the current playback"));
    assert!(staging.contains("\"not_staged\""));
    assert!(source.contains("run.finish_staging(staged)"));
    assert_eq!(
        super::create::processing_declined_note("the graph expired"),
        "Dolby Vision processing declined: the graph expired"
    );
}

#[test]
fn delayed_activation_entry_consumes_the_absolute_lease_instead_of_restarting_it() {
    let started = tokio::time::Instant::now();
    let deadline = super::create::activation_lease_deadline_at(13_000, 1_000, started);
    let entered = started + Duration::from_secs(11);
    let delayed = super::create::activation_lease_deadline_at(13_000, 12_000, entered);
    assert_eq!(deadline, started + Duration::from_secs(12));
    assert_eq!(delayed, deadline);
    assert_eq!(delayed - entered, Duration::from_secs(1));
    assert_eq!(
        super::create::activation_lease_deadline_at(13_000, 13_000, deadline),
        deadline,
        "an expired absolute lease yields no new owner lifetime",
    );
}

#[test]
fn activation_reentry_cannot_extend_the_captured_owner_deadline() {
    let started = tokio::time::Instant::now();
    let captured = super::create::activation_lease_deadline_at(13_000, 1_000, started);
    for elapsed in [2_u64, 7, 11] {
        assert_eq!(
            super::create::activation_lease_deadline_at(
                13_000,
                1_000 + elapsed as i64 * 1_000,
                started + Duration::from_secs(elapsed),
            ),
            captured,
        );
    }
    let source = hls_product_source();
    let owner = source
        .split_once("pub(in crate::http) async fn activate_session_under_authority(")
        .expect("activation owner")
        .1
        .split_once("async fn wait_for_exact_activation(")
        .expect("activation owner end")
        .0;
    assert!(owner.contains("lease_deadline: tokio::time::Instant"));
    assert!(!owner.contains("activation_lease_deadline("));
}

/// The reservation is a control-flow property of one `async fn` that needs
/// a store, a transcode manager and an authenticated owner to reach, so
/// nothing executes it. Pin it where it lives instead: reverting the
/// confirmation to the bare lease deadline, or handing the recovery read
/// the reserved deadline it must never be given, fails here.
#[test]
fn the_confirmation_reserves_recovery_budget_inside_the_owner_lease() {
    let source = hls_product_source();
    let reservation = source
        .split_once("    let confirmation_deadline = activation_confirmation_deadline(")
        .expect("the confirmation must be awaited on its own reserved deadline")
        .1
        .split_once("    let route = match confirmation {")
        .expect("confirmation settlement boundary")
        .0;
    assert!(
        reservation.contains("tokio::time::timeout_at(")
            && reservation.contains("confirmation_deadline,")
            && reservation.contains("settle_media_session_activation("),
        "the reserved deadline must bound the confirmation write itself"
    );
    assert!(
        !reservation.contains("timeout_at(lease_deadline"),
        "the confirmation must not be awaited on the raw owner lease"
    );
    // The recovery read is the beneficiary; giving it the reserved
    // deadline would hand back the very budget the reservation bought.
    assert!(
        source.contains("wait_for_confirmed_activation(&state, &activation, lease_deadline)"),
        "the committed-write recovery read must keep the full owner lease"
    );
    // A reservation that is taken only when it fits whole is the cut that
    // vanished in the case that needed it.
    let split = source
        .split_once("fn activation_confirmation_deadline(")
        .expect("the lease split must be one named function")
        .1;
    // Measuring anything other than the lease actually left would make
    // the split degrade against a constant, which is not a split at all.
    const REMAINING: &str = "lease_deadline.saturating_duration_since(tokio::time::Instant::now())";
    assert!(
        split.contains(REMAINING)
            && split.contains("ACTIVATION_CONFIRMATION_RECOVERY_MARGIN.min(remaining / 2)"),
        "the reservation must degrade with the remaining lease, never be skipped"
    );
}

/// M3's acceptance is that a seek storm starts production for exactly one
/// target. The latch decides which; this decides whether a restart that
/// arrives for a superseded one is refused. The handler cannot be reached
/// from a test -- it needs a store, a transcode manager and an
/// authenticated user -- so the decision lives in one function and this
/// pins it.
mod restart_supersession {
    use super::super::restart_is_superseded;
    use crate::playback_control::SettledTarget;

    fn settled(sequence: u64, anchor_ms: i64) -> Option<SettledTarget> {
        Some(SettledTarget {
            sequence,
            anchor_ms,
        })
    }

    #[test]
    fn a_client_that_sends_no_sequence_is_never_refused() {
        // Every client before the field existed, and Apple and Android
        // until they send it. Absent means do the work.
        assert!(!restart_is_superseded(settled(90, 1_800_000), None, 5.0));
    }

    #[test]
    fn a_playback_with_no_settled_target_is_never_refused() {
        // No session, a retired actor, or a client that has not exchanged
        // yet. Nothing to order against, so do the work.
        assert!(!restart_is_superseded(None, Some(3), 5.0));
    }

    #[test]
    fn a_restart_for_a_destination_the_client_left_is_refused() {
        // Sequence 3 asked for 5 s; the client has since settled on 1,800 s
        // at sequence 90. That session is waste before it spawns.
        assert!(restart_is_superseded(settled(90, 1_800_000), Some(3), 5.0));
    }

    #[test]
    fn the_honest_seek_arriving_next_is_never_the_one_refused() {
        // The create can reach the server before its own snapshot does, so
        // only a strictly later exchange supersedes. Equal and later both
        // proceed -- refusing either is the failure this milestone exists
        // to prevent.
        assert!(!restart_is_superseded(
            settled(90, 1_800_000),
            Some(90),
            5.0
        ));
        assert!(!restart_is_superseded(
            settled(90, 1_800_000),
            Some(91),
            5.0
        ));
    }

    #[test]
    fn a_seek_that_lands_beside_its_target_is_not_refused() {
        // 1,799.64 s against a settled 1,800 s is the same destination;
        // seeking is not exact, and refusing this would make every honest
        // seek cancel its own session.
        assert!(!restart_is_superseded(
            settled(90, 1_800_000),
            Some(3),
            1_799.64
        ));
    }

    #[test]
    fn a_malformed_start_cannot_cancel_a_session_the_viewer_wants() {
        // NaN and a negative both read as the head. That can only make a
        // restart look *less* superseded, which is the safe direction: a
        // malformed body must not be able to refuse work.
        assert!(!restart_is_superseded(settled(90, 0), Some(3), f64::NAN));
        assert!(!restart_is_superseded(settled(90, 0), Some(3), -12.0));
        // ... and it is still refused when the settled target really is
        // somewhere else, so the clamp does not become a bypass.
        assert!(restart_is_superseded(
            settled(90, 1_800_000),
            Some(3),
            f64::NAN
        ));
    }

    #[test]
    fn an_absurd_start_saturates_instead_of_wrapping_into_a_real_anchor() {
        // The float-to-int cast saturates. Were it to wrap, a huge start
        // could land on a small anchor and compare equal to a destination
        // the viewer actually wants.
        assert!(restart_is_superseded(
            settled(90, 1_800_000),
            Some(3),
            f64::MAX
        ));
        assert!(restart_is_superseded(
            settled(90, 1_800_000),
            Some(3),
            f64::INFINITY
        ));
    }
}
use super::*;

/// The replacement seam, which is where a viewer's quality change actually
/// arrives.
///
/// lab6 recorded one decision against 949 accepted exchanges because
/// `ControlState::last_selection` only sees a change *within* a session,
/// and Apple's `selectQuality` replaces the session instead. Keyed by
/// playback id rather than by `previous_session_id`, which the Apple
/// client sets only on a stall reopen — a gate needing that field on a
/// non-stall reopen matches nothing, which is exactly what the first
/// attempt at this measured.
#[test]
fn a_replacement_is_measured_against_the_session_it_replaced() {
    let selection = |height: i64| crate::playback_control::EffectiveSelection {
        candidate_id: None,
        height,
        ..sample_effective_selection()
    };
    let playback = format!("seam-playback-{}", std::process::id());
    let first = format!("{playback}-session-1");
    let second = format!("{playback}-session-2");

    // The playback's first session has nothing to be measured against.
    assert_eq!(
        remember(&playback, &first, &selection(2160), &asked_1080()),
        None,
    );
    // Its later exchanges answer nothing, so a session is never measured
    // against itself.
    assert_eq!(
        remember(&playback, &first, &selection(2160), &asked_1080()),
        None,
    );
    // A new session for the same playback is the viewer's quality change,
    // and it is measured against what the old session was delivering.
    let (previous, previous_grade) = remember(&playback, &second, &selection(1080), &asked_720())
        .expect("the replaced session is remembered");
    assert_eq!(previous.height, 2160);
    assert_eq!(previous_grade, seam_grade());
    // Exactly once: the replacement's later exchanges answer nothing, or
    // one change would be counted for the life of the session.
    assert_eq!(
        remember(&playback, &second, &selection(1080), &asked_720()),
        None,
    );
    // And a change back is its own transition.
    let (back, _) = remember(
        &playback,
        &format!("{playback}-session-3"),
        &selection(2160),
        &asked_1080(),
    )
    .expect("the second session is remembered too");
    assert_eq!(back.height, 1080);
    // A playback this node has never served is not a measurement.
    assert_eq!(
        remember(
            &format!("seam-other-{}", std::process::id()),
            "some-session",
            &selection(720),
            &asked_720(),
        ),
        None,
    );
}

/// Three gates, and the count fills with things no viewer did if any one
/// of them is dropped.
///
/// Found by review, all three confirmed against the shipped clients: a
/// playback id outlives the film (Apple mints one per `PlayerView` and
/// autoplay-next is `stop()`-then-`start()` on the same controller), and
/// the client reopens for its own reasons — a Dolby Vision fallback to the
/// HDR10 base or to a compatibility transcode, a burn-in retry, a failure
/// retry, an out-of-window seek — none of which declare a `reopen_reason`
/// and all of which move the delivered recipe on exactly the two axes
/// whose counts are the evidence about `PREPARED_AXIS`.
#[test]
fn a_replacement_the_viewer_did_not_ask_for_is_not_measured() {
    let selection = |height: i64| crate::playback_control::EffectiveSelection {
        candidate_id: None,
        height,
        ..sample_effective_selection()
    };

    // An episode boundary: same playback, new session, different film.
    let binge = format!("seam-binge-{}", std::process::id());
    assert_eq!(
        remember(&binge, "episode-1", &selection(2160), &asked_1080()),
        None,
    );
    assert_eq!(
        remember_delivered_selection(
            &binge,
            "episode-2",
            SEAM_FILE + 1,
            &asked_720(),
            &selection(1080),
            seam_grade(),
        ),
        None,
        "a new film is not a viewer changing quality",
    );

    // The client's own recovery: same film, new session, unchanged ask.
    let fallback = format!("seam-fallback-{}", std::process::id());
    assert_eq!(
        remember(&fallback, "before", &selection(2160), &asked_1080()),
        None,
    );
    assert_eq!(
        remember(&fallback, "after", &selection(1080), &asked_1080()),
        None,
        "a Dolby Vision fallback changes what is delivered, not what was asked",
    );

    // And the real thing still measures, so the gates are not simply off.
    let real = format!("seam-real-{}", std::process::id());
    assert_eq!(
        remember(&real, "one", &selection(2160), &asked_1080()),
        None
    );
    assert!(
        remember(&real, "two", &selection(1080), &asked_720()).is_some(),
        "same film, new session, and the viewer asked for something else",
    );
}

/// The table is bounded, because a node serves unboundedly many playbacks.
#[test]
fn the_remembered_selections_are_bounded() {
    let tag = format!("bound-{}", std::process::id());
    let first = format!("{tag}-0");
    let kept = format!("{tag}-kept");
    remember(&first, "s", &sample_effective_selection(), &asked_1080());
    remember(&kept, "s", &sample_effective_selection(), &asked_1080());
    for index in 1..=MAX_REMEMBERED_SELECTIONS {
        remember(
            &format!("{tag}-{index}"),
            "s",
            &sample_effective_selection(),
            &asked_1080(),
        );
        // Touched throughout, and therefore kept: eviction is by last
        // touch, not by first sight. Insertion order would drop the
        // two-hour film first, and mid-film is exactly when a viewer
        // changes quality.
        remember(&kept, "s", &sample_effective_selection(), &asked_1080());
    }
    let guard = DELIVERED_SELECTIONS.lock().expect("lock");
    let table = guard.as_ref().expect("table");
    assert!(table.by_playback.len() <= MAX_REMEMBERED_SELECTIONS);
    assert_eq!(table.by_playback.len(), table.order.len());
    assert!(
        !table.by_playback.contains_key(&first),
        "the least recently touched entry is evicted",
    );
    assert!(
        table.by_playback.contains_key(&kept),
        "and one touched throughout survives however many arrive after it",
    );
}

/// One film, one grade — the seam's other two gates held constant so a
/// test that means to vary the session varies only the session.
const SEAM_FILE: i64 = 4_242;

fn seam_grade() -> crate::playback_control::GradeIntent {
    crate::playback_control::GradeIntent {
        hdr10: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
    }
}

fn remember(
    playback: &str,
    session: &str,
    delivered: &crate::playback_control::EffectiveSelection,
    asked: &crate::playback_control::ClientSelection,
) -> Option<(
    crate::playback_control::EffectiveSelection,
    crate::playback_control::GradeIntent,
)> {
    remember_delivered_selection(playback, session, SEAM_FILE, asked, delivered, seam_grade())
}

fn asked_at(
    quality: crate::playback_control::QualitySelection,
) -> crate::playback_control::ClientSelection {
    crate::playback_control::ClientSelection {
        quality,
        audio_track: Some(0),
        subtitle: crate::playback_control::SubtitleSelection {
            mode: crate::playback_control::SubtitleMode::Off,
            track: None,
        },
        audio_offset_ms: 0,
        codec: crate::playback_control::CodecPolicy::Auto,
        dynamic_range: crate::playback_control::DynamicRangePolicy::Auto,
    }
}

fn asked_1080() -> crate::playback_control::ClientSelection {
    asked_at(crate::playback_control::QualitySelection::Manual { height: 1080 })
}

fn asked_720() -> crate::playback_control::ClientSelection {
    asked_at(crate::playback_control::QualitySelection::Manual { height: 720 })
}

/// A minimal delivered selection; only `height` matters to these tests.
fn sample_effective_selection() -> crate::playback_control::EffectiveSelection {
    crate::playback_control::EffectiveSelection {
        audio_alternates: false,
        candidate_id: None,
        height: 1080,
        quality_auto: false,
        codec: "server_selected".to_owned(),
        dynamic_range: Some("sdr".to_owned()),
        audio_track: None,
        audio_offset_ms: 0,
        subtitle_burn: None,
    }
}

/// A fixed clock for the plan-review tests. `review_client_plan` reads it
/// to decide which of the client's learned limits still apply, so a test
/// on the real clock would rot the moment a fixture aged out.
const NOW_MS: i64 = 1_756_400_000_000;
use crate::transcode::HlsDeliveryFixture;
use crate::transcode::session_description::session_delivered_dolby_vision_profile;
use crate::subtitle_names::*;
use plurx_core::domain::SubtitleStream;
use http_body_util::BodyExt;
use std::time::Duration;

async fn activate_ready(
    store: &Arc<dyn plurx_core::store::Store>,
    mut activation: MediaSessionActivation,
) -> MediaSessionRoute {
    activation.publication_ready_at_ms = MEDIA_SESSION_PUBLICATION_BLOCKED;
    store
        .activate_media_session(&activation)
        .await
        .expect("prepare media route")
        .expect("media route preparation accepted");
    let publication_ready_at_ms = activation
        .expected_predecessor_incarnation_id
        .as_ref()
        .map_or(0, |_| {
            activation
                .now_ms
                .saturating_add(plurx_core::domain::MEDIA_SESSION_HANDOFF_SAFETY_WINDOW_MS)
        });
    store
        .settle_media_session_activation(
            &activation,
            MediaSessionActivationSettlement::Confirm {
                publication_ready_at_ms,
            },
            activation.now_ms,
        )
        .await
        .expect("confirm media route")
        .expect("media route confirmation accepted")
}

async fn activate_fixture_route(fixture: &HlsDeliveryFixture, session_id: &str, playback_id: &str) {
    activate_fixture_route_with_response(fixture, session_id, playback_id, "{}".to_owned()).await;
}

async fn activate_fixture_route_with_response(
    fixture: &HlsDeliveryFixture,
    session_id: &str,
    playback_id: &str,
    response_json: String,
) {
    let user = fixture
        .store
        .create_user(playback_id, "hash", false)
        .await
        .expect("status fixture user");
    let now_ms = unix_ms();
    activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.to_owned(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: playback_id.to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: fixture.state.node_id.clone(),
            lease_expires_at_ms: now_ms.saturating_add(60_000),
            recipe_json: "{}".to_owned(),
            response_json,
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms,
        },
    )
    .await;
}

#[tokio::test]
async fn driven_local_body_rejects_queued_data_after_terminal_failure() {
    let (sender, receiver) = tokio::sync::mpsc::channel(1);
    let (chunk, accepted_bytes) = test_resident_chunk(Bytes::from_static(b"stale-chunk"));
    sender.send(chunk).await.expect("body receiver");
    let terminal = StreamedBodyTerminal::new();
    terminal.fail(
        std::io::ErrorKind::TimedOut,
        "body deadline expired".to_owned(),
    );
    drop(sender);

    let mut body = resident_local_body(
        receiver,
        terminal,
        tokio::time::Instant::now() + Duration::from_secs(60),
    );
    let error = body
        .frame()
        .await
        .expect("terminal error frame")
        .expect_err("the driven body must expose the producer failure");
    assert!(error.to_string().contains("body deadline expired"));
    assert!(body.frame().await.is_none());
    assert_eq!(accepted_bytes(), 0, "stale bytes must not be acknowledged");
}

/// Review of #1299: the local indexer's reason -- which can carry source
/// paths and ffmpeg's stderr -- reached the client in the refusal message.
#[test]
fn an_unindexable_title_tells_the_client_the_code_not_the_indexer_log() {
    let error = crate::transcode::vod_refusal_error(
        "vod_index_unavailable",
        "this node cannot index this title: ffmpeg: /srv/media/Film.mkv: Invalid data",
    );
    match super::create::session_start_error(7, error) {
        ApiError::Typed {
            status,
            code,
            message,
        } => {
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(code, "vod_index_pending");
            assert!(!message.contains("/srv"), "{message}");
            assert!(!message.contains("ffmpeg"), "{message}");
        }
        other => panic!("not a typed refusal: {other:?}"),
    }
}

/// An engine attestation's refusal names the font, rule or library file it
/// stopped on. That is for the log, not for the viewer.
#[test]
fn an_unattested_engine_tells_the_client_the_code_not_the_server_path() {
    let error = crate::transcode::vod_refusal_error(
        "vod_engine_unattested",
        "Fontconfig rules and resolved font files could not be attested: \
         /srv/fonts/Face.ttf changed while it was being attested",
    );
    match super::create::session_start_error(7, error) {
        ApiError::Typed {
            status,
            code,
            message,
        } => {
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(code, "vod_engine_unattested");
            assert!(!message.contains("/srv"), "{message}");
            assert!(!message.contains("Face.ttf"), "{message}");
        }
        other => panic!("not a typed refusal: {other:?}"),
    }
}

#[test]
fn same_incarnation_publication_rejection_is_retryable_not_not_found() {
    let error = response_publication_rejection(
        crate::transcode::MediaResponsePublicationRejection::StateChanged,
    );
    assert!(matches!(
        error,
        ApiError::Typed {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "response_state_changed",
            ..
        }
    ));
}

#[test]
fn beyond_frontier_publication_rejection_is_typed_producer_ended() {
    let error = response_publication_rejection(
        crate::transcode::MediaResponsePublicationRejection::ProducerEnded(
            "process_exit".to_owned(),
        ),
    );
    assert!(matches!(
        error,
        ApiError::Typed {
            status: StatusCode::BAD_GATEWAY,
            code: "producer_ended",
            ref message,
        } if message.contains("process_exit")
    ));
}

#[test]
fn if_none_match_uses_http_weak_comparison() {
    assert!(etag_matches(Some("W/\"artifact\""), "\"artifact\""));
    assert!(etag_matches(
        Some("\"other\", W/\"artifact\""),
        "\"artifact\""
    ));
    assert!(etag_matches(Some("*"), "\"artifact\""));
    assert!(!etag_matches(Some("W/\"other\""), "\"artifact\""));
}

#[test]
fn vod_resurrection_uncertainty_is_retryable_not_not_found() {
    let error = vod_resurrection_unavailable();
    assert!(matches!(
        error,
        ApiError::Typed {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "vod_resurrection_unavailable",
            ..
        }
    ));
}

#[test]
fn publication_subdeadline_never_outlives_its_request() {
    let request_deadline = Instant::now();
    assert_eq!(
        response_publication_deadline_before(request_deadline),
        request_deadline
    );
}

#[tokio::test(start_paused = true)]
async fn prepared_body_rejects_buffered_bytes_after_absolute_lifetime() {
    let response = bound_admitted_media_body(Response::new(Body::from("late bytes")));
    tokio::time::advance(MAX_ADMITTED_MEDIA_BODY_LIFETIME).await;
    let error = response
        .into_body()
        .into_data_stream()
        .next()
        .await
        .expect("expired prepared body terminal item")
        .expect_err("expired prepared bytes must not be exposed");
    assert!(error.to_string().contains("maximum admitted body lifetime"));
}

#[tokio::test(start_paused = true)]
async fn streamed_response_settlement_capacity_is_bounded_before_visibility() {
    let slots = Arc::new(tokio::sync::Semaphore::new(1));
    let held = Arc::clone(&slots)
        .acquire_owned()
        .await
        .expect("first settlement permit");
    let deadline = tokio::time::Instant::now().into_std() + Duration::from_millis(1);
    let error = reserve_response_completion_from(slots, deadline)
        .await
        .expect_err("a second streamed response must not exceed settlement capacity");
    assert!(matches!(
        error,
        ApiError::Typed {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "response_completion_capacity",
            ..
        }
    ));
    drop(held);
}

#[tokio::test(start_paused = true)]
async fn terminal_store_wait_uses_the_absolute_attempt_deadline() {
    let deadline = tokio::time::Instant::now() + TERMINAL_COMMIT_RETRY_BUDGET;
    let stalled =
        tokio::spawn(
            async move { terminal_io_before(deadline, std::future::pending::<()>()).await },
        );
    tokio::task::yield_now().await;
    tokio::time::advance(TERMINAL_COMMIT_RETRY_BUDGET).await;
    assert_eq!(
        stalled.await.expect("bounded Store wait task"),
        None,
        "a Store operation cannot outlive the terminal attempt budget"
    );
}

#[tokio::test(start_paused = true)]
async fn local_start_pin_timeout_is_retryable_service_unavailable() {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let pending = pin_shared_session_for_local_start(
        deadline,
        std::future::pending::<Result<bool, StoreError>>(),
    );
    tokio::pin!(pending);
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(5)).await;
    assert!(matches!(
        pending.await,
        Err(ApiError::ServiceUnavailable(message))
            if message == crate::transcode::start_infrastructure_error(
                "shared cache pin exceeded the start deadline"
            )
    ));
}

#[tokio::test]
async fn active_durable_route_without_local_worker_maps_to_owner_transition() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "unrelated-worker").await;
    let session_id = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    let recipe = RemoteStartRequest {
        retained_output: None,
        retained_output_receiver: None,
        candidate_catalog: None,
        candidate_id: None,
        presentation_target: None,
        decoder_caps: None,
        protocol_version: crate::media_pool::PROTOCOL_VERSION,
        incarnation_id: generation.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        source_size: 1,
        source_mtime: 1,
        typeless_playlist: true,
        library_channel: None,
        request: crate::transcode::SessionRequest {
            subtitle_burn_pq: false,
            split_audio: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            source_telemetry: None,
            speaker_atmos_source: None,
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            control_sequence: None,
            file_id: 1,
            playback_id: "control-transition".to_owned(),
            request_id: Some(generation.clone()),
            automatic: true,
            previous_session_id: None,
            reopen_reason: None,
            kind: crate::transcode::SessionKind::Transcode { height: 720 },
            start_seconds: 0.0,
            audio_index: None,
            audio_delivery: None,
            audio_claim: None,
            subtitle_burn: None,
            audio_offset_ms: 0,
            hdr10: false,
            presentation: crate::transcode::Presentation::Vod,
            block_budget_secs: None,
            transport: None,
        },
    };
    let start = StartResponse {
        hdr10plus: None,
        processed_upgrade: None,
        enhancement: None,
        effective_processing: None,
        delivered_audio: None,
        quality_catalog_status: None,
        display_aware_auto_protocol: Some("route-v1".to_owned()),
        quality_candidate_id: None,
        quality_candidates: None,
        measured_candidate_outputs: None,
        session_id: session_id.clone(),
        playlist_url: format!("/api/v1/hls/{session_id}/index.m3u8"),
        duration_ms: Some(60_000),
        start_seconds: 0.0,
        media_origin_ms: Some(0),
        height: 720,
        encoder: "software".to_owned(),
        vod: false,
        startup_seek_ready_ms: None,
        ladder: vec![],
        prior_kbps: None,
        delivered_dynamic_range: Some("sdr".to_owned()),
        delivered_dolby_vision_profile: None,
        delivered_hdr10plus: None,
        control: crate::playback_control::ControlBootstrap::new(
            &session_id,
            &generation,
            1,
            crate::playback_control::ROLLING_LEASE_TIMEOUT_MS,
        ),
        plan_notes: Vec::new(),
    };
    let route = MediaSessionRoute {
        recovery_epoch: String::new(),
        incarnation_id: generation.clone(),
        session_id,
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id: "control-transition".to_owned(),
        request_fingerprint: "a".repeat(64),
        owner_node_id: "test-node".to_owned(),
        owner_epoch: 1,
        lease_expires_at_ms: unix_ms() + 60_000,
        state: "active".to_owned(),
        terminal_reason: None,
        publication_ready_at_ms: 0,
        recipe_json: serde_json::to_string(&recipe).expect("recipe"),
        response_json: serde_json::to_string(&start).expect("response"),
        produced_playable_through_ms: 0,
        fetched_through_ms: 0,
        media_origin_ms: 0,
        media_sequence: 0,
        discontinuity_sequence: 0,
        updated_at_ms: unix_ms(),
        drain_deadline_ms: None,
    };
    let request = crate::playback_control::ControlRequestV1 {
        intent: None,
        protocol: crate::playback_control::PROTOCOL_V1.to_owned(),
        generation,
        control_epoch: 1,
        client_instance_id: uuid::Uuid::new_v4().to_string(),
        sequence: 1,
        demand: crate::playback_control::PlaybackDemand::Active,
        position_ms: 1_000,
        buffered_from_ms: Some(0),
        buffered_through_ms: 10_000,
        playback_rate: 1.0,
        render_state: crate::playback_control::RenderState::Rendering,
        seek_target_ms: None,
        observed_download_bps: None,
        selection: crate::playback_control::ClientSelection {
            quality: crate::playback_control::QualitySelection::Auto {
                height: None,
                candidate_id: None,
            },
            audio_track: None,
            subtitle: crate::playback_control::SubtitleSelection {
                mode: crate::playback_control::SubtitleMode::Off,
                track: None,
            },
            audio_offset_ms: 0,
            codec: crate::playback_control::CodecPolicy::Auto,
            dynamic_range: crate::playback_control::DynamicRangePolicy::Auto,
        },
        capabilities: Some(crate::playback_control::DynamicCapabilities {
            presentation_target: None,
            decoder_caps: None,
            platform: crate::playback_control::ClientPlatform::Web,
            max_height: 1080,
            codecs: vec![crate::playback_control::CodecPolicy::H264],
            dynamic_ranges: vec![crate::playback_control::DynamicRangePolicy::Sdr],
            dual_player_preparation: false,
        }),
        observation: None,
        acknowledgement: None,
        supported_actions: None,
    };

    let response = control_local(&fixture.state, &route, request, i64::MAX).await;
    assert_eq!(response.status(), StatusCode::TOO_EARLY);
}

#[tokio::test]
async fn public_delete_tombstones_expired_route_but_reports_unreachable_exact_owner() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "unrelated-delete-worker").await;
    let user = fixture
        .store
        .create_user("delete-transition", "hash", false)
        .await
        .expect("delete user");
    let session_id = uuid::Uuid::new_v4().to_string();
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    let route = activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id,
            session_id: session_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "delete-transition".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: "former-owner".to_owned(),
            // The row is explicitly active but already outside its owner
            // lease at current wall time: routing must call this a
            // transition, while DELETE must still tombstone it.
            lease_expires_at_ms: 2,
            recipe_json: "{}".to_owned(),
            response_json: "{}".to_owned(),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms: 1,
        },
    )
    .await;
    let mut stale_cached_local = route.clone();
    stale_cached_local.owner_node_id = fixture.state.node_id.clone();
    fixture
        .state
        .media_sessions
        .cache_route(stale_cached_local)
        .await;

    let Err(transition) = status_local_before_with_relay(
        &fixture.state,
        &session_id,
        Instant::now() + Duration::from_secs(1),
        false,
    )
    .await
    else {
        panic!("expired active route is not local status absence")
    };
    // The recipe here is `{}`, which no successor can act on, so the
    // expired owner is loss rather than a transition. DELETE below must
    // tombstone it either way.
    assert!(matches!(
        transition,
        ApiError::TypedDetail {
            status: StatusCode::GONE,
            code: "media_owner_lost",
            ..
        }
    ));

    assert_eq!(
        delete(State(fixture.state.clone()), AxPath(session_id.clone()),).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "durable termination is not a claim that unreachable owner cleanup settled"
    );
    let ended = fixture
        .store
        .media_session_route(&session_id)
        .await
        .expect("ended route lookup")
        .expect("ended route");
    assert_eq!(ended.state, "ended");
    assert_eq!(ended.owner_node_id, route.owner_node_id);
    assert_eq!(ended.incarnation_id, route.incarnation_id);
    let Err(terminal) = status_local_before_with_relay(
        &fixture.state,
        &session_id,
        Instant::now() + Duration::from_secs(1),
        false,
    )
    .await
    else {
        panic!("terminal status must not return a response")
    };
    assert!(matches!(
        terminal,
        ApiError::Typed {
            status: StatusCode::GONE,
            code: "media_session_ended",
            ..
        }
    ));
}

#[tokio::test]
async fn public_delete_confirmed_absence_still_releases_a_local_attachment() {
    let dir = crate::test_tempdir().expect("state dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    assert!(fixture.worker_is_registered(&session_id).await);

    assert_eq!(
        delete(State(fixture.state.clone()), AxPath(session_id.clone()),).await,
        StatusCode::NO_CONTENT
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while fixture.worker_is_registered(&session_id).await {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("confirmed durable absence eventually releases the rolling attachment");
}

#[tokio::test]
async fn public_delete_tombstones_and_stops_the_exact_local_owner() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "delete-exact-unrelated").await;
    let session_id = uuid::Uuid::new_v4().to_string();
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    let _owner = install_vod_http_session(&fixture, dir.path(), &session_id).await;
    let user = fixture
        .store
        .create_user("delete-exact", "hash", false)
        .await
        .expect("delete exact user");
    let route = activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: incarnation_id.clone(),
            session_id: session_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "delete-exact".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: fixture.state.node_id.clone(),
            lease_expires_at_ms: unix_ms() + 60_000,
            recipe_json: "{}".to_owned(),
            response_json: "{}".to_owned(),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms: unix_ms(),
        },
    )
    .await;

    assert_eq!(
        delete(State(fixture.state.clone()), AxPath(session_id.clone()),).await,
        StatusCode::NO_CONTENT
    );
    let ended = fixture
        .store
        .media_session_route(&session_id)
        .await
        .expect("ended exact route lookup")
        .expect("ended exact route");
    assert_eq!(ended.state, "ended");
    assert_eq!(ended.incarnation_id, incarnation_id);
    assert_eq!(ended.owner_node_id, route.owner_node_id);
    assert_eq!(ended.terminal_reason.as_deref(), Some("deleted"));
    assert_eq!(
        ended.publication_ready_at_ms, 0,
        "204 requires durable exact-owner projection completion"
    );
    assert!(
            fixture
                .state
                .transcode
                .hls_session_status(&session_id)
                .await
                .is_none(),
            "204 means the exact local VOD attachment has settled, not only that its route was tombstoned"
        );
}

#[tokio::test]
async fn durable_delete_tombstone_blocks_media_before_local_stop() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "delete-gap-unrelated").await;
    let session_id = uuid::Uuid::new_v4().to_string();
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    let _owner = install_vod_http_session(&fixture, dir.path(), &session_id).await;
    let user = fixture
        .store
        .create_user("delete-gap", "hash", false)
        .await
        .expect("delete gap user");
    activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id,
            session_id: session_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "delete-gap".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: fixture.state.node_id.clone(),
            lease_expires_at_ms: unix_ms() + 60_000,
            recipe_json: "{}".to_owned(),
            response_json: "{}".to_owned(),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms: unix_ms(),
        },
    )
    .await;

    let pause = pause_release_after_tombstone(&fixture.state, &session_id);
    let detach_pause = fixture
        .state
        .transcode
        .arm_vod_terminal_detach_pause_for_test();
    let deletion = tokio::spawn({
        let state = fixture.state.clone();
        let session_id = session_id.clone();
        async move { delete(State(state), AxPath(session_id)).await }
    });
    let detach_held = detach_pause.reached().await;
    let tombstone_held = pause.reached().await;
    assert!(
        fixture
            .state
            .transcode
            .vod_has_attached_reader_for_test(&session_id)
            .await,
        "the barrier is specifically inside the tombstone-to-VOD-detach gap"
    );
    let media = playlist(
        State(fixture.state.clone()),
        AxPath(session_id.clone()),
        Query(PlaylistQuery::default()),
        HeaderMap::new(),
    )
    .await;
    assert!(
        matches!(
            media,
            Err(ApiError::Typed {
                status: StatusCode::GONE,
                code: "media_session_ended",
                ..
            })
        ),
        "the cached durable tombstone must refuse media before actor cleanup"
    );

    detach_held.release();
    tombstone_held.release();
    assert_eq!(
        deletion.await.expect("delete gap task"),
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn lingering_local_status_cannot_publish_after_durable_owner_moves_remote() {
    let dir = crate::test_tempdir().expect("state dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    assert!(fixture.worker_is_registered(&session_id).await);
    let user = fixture
        .store
        .create_user("status-owner-moved", "hash", false)
        .await
        .expect("status user");
    activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "status-owner-moved".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: "new-owner".to_owned(),
            lease_expires_at_ms: unix_ms() + 60_000,
            recipe_json: "{}".to_owned(),
            response_json: "{}".to_owned(),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms: unix_ms(),
        },
    )
    .await;

    let result = status_local_before_with_relay(
        &fixture.state,
        &session_id,
        Instant::now() + Duration::from_secs(1),
        false,
    )
    .await;
    assert!(
        matches!(result, Err(ApiError::Conflict(_))),
        "a lingering predecessor actor cannot authorize stale status"
    );
    let rerouted = tokio::time::timeout(
        Duration::from_millis(250),
        status_local_before_with_relay(
            &fixture.state,
            &session_id,
            Instant::now() + Duration::from_millis(200),
            true,
        ),
    )
    .await
    .expect("status reroute is bounded by the inherited deadline");
    assert!(matches!(rerouted, Err(ApiError::ServiceUnavailable(_))));
}

#[tokio::test]
async fn status_classifies_durable_absence_before_local_telemetry() {
    let dir = crate::test_tempdir().expect("state dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    assert!(fixture.worker_is_registered(&session_id).await);
    let lookups = observe_status_lookups(&fixture.state, &session_id);

    let result = status_local_before_with_relay(
        &fixture.state,
        &session_id,
        Instant::now() + Duration::from_secs(1),
        false,
    )
    .await;
    assert!(matches!(result, Err(ApiError::NotFound("hls session"))));
    assert_eq!(
        lookups.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "an unowned capability must not query a lingering local actor"
    );

    // The same observer counts a lookup once the route is owned here, so
    // the zero above is an absence, not a point that never records.
    activate_fixture_route(&fixture, &session_id, "status-lookup-owned").await;
    let _ = status_local_before_with_relay(
        &fixture.state,
        &session_id,
        Instant::now() + Duration::from_secs(1),
        false,
    )
    .await;
    assert_eq!(
        lookups.load(std::sync::atomic::Ordering::Relaxed),
        1,
        "an owned local route queries its actor once"
    );
}

async fn assert_rolling_status_before_and_after_media(
    fixture: &HlsDeliveryFixture,
    dir: &std::path::Path,
    session_id: &str,
) {
    activate_fixture_route(fixture, session_id, &format!("{session_id}-playback")).await;

    let before = status(
        State(fixture.state.clone()),
        AxPath(session_id.to_owned()),
        HeaderMap::new(),
    )
    .await
    .expect("status before media publication");
    assert_eq!(before.status(), StatusCode::OK);
    let before_body = axum::body::to_bytes(before.into_body(), 1024 * 1024)
        .await
        .expect("status body before media");
    let before_json: serde_json::Value =
        serde_json::from_slice(&before_body).expect("status JSON before media");
    assert!(before_json.get("producer_state").is_some());
    assert!(matches!(
        fixture.last_renewal_kind().await,
        "test-transcode-start" | "test-copy-start"
    ));

    fixture.hold_actor_managed_producer().await;
    let held_before = fixture.actor_snapshot().await;
    assert_eq!(held_before.producer_control.physical_flow, "held");
    let held = status(
        State(fixture.state.clone()),
        AxPath(session_id.to_owned()),
        HeaderMap::new(),
    )
    .await
    .expect("status while producer held");
    assert_eq!(held.status(), StatusCode::OK);
    let held_after = fixture.actor_snapshot().await;
    assert_status_snapshot_is_observational(held_before, held_after);
    fixture.mark_started().await;

    let segment_name = "seg00000.m4s";
    let segment_bytes = b"published-media";
    tokio::fs::write(dir.join(segment_name), segment_bytes)
        .await
        .expect("status fixture media");
    let media = segment(
        State(fixture.state.clone()),
        AxPath((session_id.to_owned(), segment_name.to_owned())),
        HeaderMap::new(),
    )
    .await
    .expect("published media response");
    let delivered = axum::body::to_bytes(media.into_body(), segment_bytes.len() + 1)
        .await
        .expect("published media body");
    assert_eq!(delivered.as_ref(), segment_bytes);
    fixture
        .wait_for_delivery_projection("media-segment", Some(0))
        .await;

    let published_before = fixture.actor_snapshot().await;
    let after = status(
        State(fixture.state.clone()),
        AxPath(session_id.to_owned()),
        HeaderMap::new(),
    )
    .await
    .expect("status after media publication");
    assert_eq!(after.status(), StatusCode::OK);
    let after_body = axum::body::to_bytes(after.into_body(), 1024 * 1024)
        .await
        .expect("status body after media");
    let after_json: serde_json::Value =
        serde_json::from_slice(&after_body).expect("status JSON after media");
    assert_eq!(
        after_json["delivered_bytes"],
        serde_json::Value::from(segment_bytes.len() as i64)
    );
    assert_eq!(
        fixture.last_renewal_kind().await,
        "media-segment",
        "status remains observational after publication"
    );
    let published_after = fixture.actor_snapshot().await;
    assert_status_snapshot_is_observational(published_before, published_after);
}

fn assert_status_snapshot_is_observational(
    mut before: crate::playback_control::RollingLeaseSnapshot,
    mut after: crate::playback_control::RollingLeaseSnapshot,
) {
    before.delivery.producer_progress_idle_ms = 0;
    after.delivery.producer_progress_idle_ms = 0;
    if let Some(exit) = before.delivery.producer_exit.as_mut() {
        exit.observed_idle_ms = 0;
    }
    if let Some(exit) = after.delivery.producer_exit.as_mut() {
        exit.observed_idle_ms = 0;
    }
    before.producer_control.deadline_remaining_ms =
        before.producer_control.deadline_remaining_ms.map(|_| 0);
    after.producer_control.deadline_remaining_ms =
        after.producer_control.deadline_remaining_ms.map(|_| 0);
    before.producer_control.due_overdue_ms = before.producer_control.due_overdue_ms.map(|_| 0);
    after.producer_control.due_overdue_ms = after.producer_control.due_overdue_ms.map(|_| 0);
    before.producer_control.executor_pending_decision_age_ms = before
        .producer_control
        .executor_pending_decision_age_ms
        .map(|_| 0);
    after.producer_control.executor_pending_decision_age_ms = after
        .producer_control
        .executor_pending_decision_age_ms
        .map(|_| 0);
    before.producer_control.pending_probe_deadline_remaining_ms = before
        .producer_control
        .pending_probe_deadline_remaining_ms
        .map(|_| 0);
    after.producer_control.pending_probe_deadline_remaining_ms = after
        .producer_control
        .pending_probe_deadline_remaining_ms
        .map(|_| 0);
    // The read is itself an actor command, so its ingress coordinate must
    // advance. It is ordering evidence, not playback-state mutation.
    before.producer_control.last_applied_sequence = 0;
    after.producer_control.last_applied_sequence = 0;

    assert_eq!(after.mode, before.mode);
    assert_eq!(after.last_renewal_kind, before.last_renewal_kind);
    assert_eq!(after.demand, before.demand);
    assert_eq!(after.settled_target, before.settled_target);
    assert_eq!(after.delivery, before.delivery);
    assert_eq!(after.retired, before.retired);
    assert_eq!(after.terminal, before.terminal);
    assert_eq!(after.expiration_claimed, before.expiration_claimed);
    assert_eq!(after.producer_control, before.producer_control);
}

#[tokio::test]
async fn rolling_status_authz_covers_live_transcode_and_remux() {
    let transcode_dir = crate::test_tempdir().expect("transcode status directory");
    let transcode_id = uuid::Uuid::new_v4().to_string();
    let transcode =
        HlsDeliveryFixture::publish_actor_managed(transcode_dir.path(), &transcode_id).await;
    assert_rolling_status_before_and_after_media(&transcode, transcode_dir.path(), &transcode_id)
        .await;

    let remux_dir = crate::test_tempdir().expect("remux status directory");
    let remux_id = uuid::Uuid::new_v4().to_string();
    let feed = plurx_core::testfixtures::pipe_with_distinct_hevc_sample_entries("closed-gop");
    let mut reader = plurx_core::fmp4::FragmentReader::new();
    reader.push(&feed);
    let Some(plurx_core::fmp4::Unit::Init(init)) =
        reader.next_unit().expect("parse remux init fixture")
    else {
        panic!("remux fixture must begin with init");
    };
    tokio::fs::write(remux_dir.path().join("init.mp4"), init.bytes)
        .await
        .expect("write complete remux init");
    let remux = HlsDeliveryFixture::publish_copy_actor_managed(remux_dir.path(), &remux_id).await;
    assert_rolling_status_before_and_after_media(&remux, remux_dir.path(), &remux_id).await;
}

#[tokio::test]
async fn rolling_status_authz_does_not_change_vod_status_publication() {
    let dir = crate::test_tempdir().expect("VOD status directory");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "rolling-unused").await;
    let session_id = uuid::Uuid::new_v4().to_string();
    let _owner = install_vod_http_session(&fixture, dir.path(), &session_id).await;
    activate_fixture_route(&fixture, &session_id, "vod-status-playback").await;

    let response = status(
        State(fixture.state.clone()),
        AxPath(session_id),
        HeaderMap::new(),
    )
    .await
    .expect("VOD status remains independently authorized");
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("VOD status body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("VOD status JSON");
    assert!(json.get("producer_state").is_some());
}

#[tokio::test]
async fn cancelling_public_delete_does_not_cancel_its_admitted_cleanup_owner() {
    let dir = crate::test_tempdir().expect("state dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    let pause = pause_release_after_fence(&fixture.state, &session_id);

    let request = tokio::spawn({
        let state = fixture.state.clone();
        let session_id = session_id.clone();
        async move { delete(State(state), AxPath(session_id)).await }
    });
    let held = pause.reached().await;
    request.abort();
    assert!(request
        .await
        .expect_err("public DELETE request cancelled")
        .is_cancelled());
    held.release();

    tokio::time::timeout(Duration::from_secs(2), async {
        while fixture.worker_is_registered(&session_id).await {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "detached DELETE cleanup survives caller cancellation: {}",
            fixture.worker_retirement_debug(&session_id)
        )
    });
}

#[tokio::test]
async fn commit_unknown_delete_stays_fenced_until_definitive_reconciliation() {
    let dir = crate::test_tempdir().expect("state dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    inject_release_error(&fixture.state, &session_id);
    let settlement = match fixture
        .state
        .media_sessions
        .begin_release_reconciliation(&session_id)
        .await
    {
        ReleaseAdmission::Won(settlement) => settlement,
        ReleaseAdmission::Joined(_) | ReleaseAdmission::Full => panic!("first release wins"),
    };

    assert_eq!(
        release_session(
            fixture.state.clone(),
            session_id.clone(),
            Arc::clone(&settlement),
            crate::vodserve::Terminal::Deleted,
            "released by client",
        )
        .await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(
        fixture
            .state
            .media_sessions
            .route_resolution_before(
                &session_id,
                &fixture.state.node_id,
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .is_err(),
        "a commit-unknown End retains its fail-closed publication fence"
    );

    let definitive = fixture
        .store
        .end_media_session(&session_id, "deleted", unix_ms())
        .await
        .expect("idempotent release reconciliation");
    assert!(definitive.is_none(), "fixture has no durable route");
    fixture
        .state
        .media_sessions
        .complete_release_absent(&session_id)
        .await;
    fixture
        .state
        .transcode
        .complete_session_release(&session_id);
    fixture
        .state
        .media_sessions
        .complete_release_settlement(&session_id, &settlement, StatusCode::NO_CONTENT)
        .await;
    assert!(matches!(
        fixture
            .state
            .media_sessions
            .route_resolution_before(
                &session_id,
                &fixture.state.node_id,
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .expect("definitive absence after reconciliation"),
        DurableRouteResolution::Absent
    ));
}

#[tokio::test]
async fn rolling_native_split_authorizes_both_renditions_and_holds_unpublished_video() {
    let dir = crate::test_tempdir().expect("split session directory");
    let session = uuid::Uuid::new_v4().to_string();
    let feed = plurx_core::testfixtures::pipe("closed-gop");
    let mut reader = plurx_core::fmp4::FragmentReader::new();
    reader.push(&feed);
    let Some(plurx_core::fmp4::Unit::Init(init)) = reader.next_unit().expect("fixture init") else {
        panic!("HEVC fixture has no initialization");
    };
    let Some(plurx_core::fmp4::Unit::Fragment(fragment)) =
        reader.next_unit().expect("fixture fragment")
    else {
        panic!("HEVC fixture has no first fragment");
    };
    for (name, bytes) in [
        ("init.mp4", init.bytes.as_slice()),
        ("seg00000.m4s", fragment.bytes.as_slice()),
        ("split-audio.mp4", b"audio init"),
        ("split-video.mp4", b"video init"),
        ("split-audio-seg00000.m4s", b"audio segment"),
        ("split-video-seg00000.m4s", b"video segment"),
        ("split-video-seg00012.m4s", b"unpublished ordinary video"),
    ] {
        tokio::fs::write(dir.path().join(name), bytes)
            .await
            .expect("seed split object");
    }
    let (fixture, ids) =
        HlsDeliveryFixture::publish_native_split_actor_managed(dir.path(), &session).await;
    activate_fixture_route(&fixture, &session, "split-playback").await;

    let master = master_playlist_response(
        State(fixture.state.clone()),
        AxPath(session.clone()),
        Query(PlaylistQuery {
            native: None,
            acquisition_start_ms: None,
            subtitle: None,
            diagnostic: None,
        }),
        HeaderMap::new(),
    )
    .await
    .expect("authenticate split master");
    let master = axum::body::to_bytes(master.into_body(), 16_384)
        .await
        .expect("split master body");
    let master = std::str::from_utf8(&master).expect("split master UTF-8");
    assert!(master.contains("CODECS=\"hev1."));
    assert!(
        master.contains("VIDEO-RANGE=PQ,AUDIO=\"audio\""),
        "{master}"
    );
    assert!(master.contains("CHANNELS=\"2\""), "{master}");

    for (role, id, init, bytes, renewal, fetched) in [
        (
            "audio",
            &ids.audio,
            &b"audio init"[..],
            &b"audio segment"[..],
            "audio-media-segment",
            None,
        ),
        (
            "video",
            &ids.video,
            &b"video init"[..],
            &b"video segment"[..],
            "split-video-media-segment",
            Some(0),
        ),
    ] {
        assert!(master.contains(&format!("{role}/{id}/index.m3u8")));
        let playlist = child_playlist(
            State(fixture.state.clone()),
            AxPath((session.clone(), role.into(), id.clone())),
            HeaderMap::new(),
        )
        .await
        .expect("authenticate split child playlist");
        let playlist = axum::body::to_bytes(playlist.into_body(), 16_384)
            .await
            .expect("split playlist body");
        let playlist = std::str::from_utf8(&playlist).expect("child playlist UTF-8");
        assert!(playlist.contains(&format!("init/{id}.mp4")));
        assert!(playlist.contains("segment/0.m4s"));
        assert!(!playlist.contains("segment/12.m4s"));

        for (kind, object, expected) in [
            ("init", format!("{id}.mp4"), init),
            ("segment", "0.m4s".into(), bytes),
        ] {
            let name = format!("{role}/{kind}/{object}");
            let response = child_segment(
                State(fixture.state.clone()),
                AxPath((
                    session.clone(),
                    role.into(),
                    id.clone(),
                    kind.into(),
                    object,
                )),
                HeaderMap::new(),
            )
            .await
            .expect("authenticate split media object");
            let (piece, _) = super::super::slow_delivery::marked(&response)
                .expect("a split object is a watched video piece");
            assert_eq!(piece, name);
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .expect("split media body")
                    .as_ref(),
                expected,
            );
        }
        fixture.wait_for_delivery_projection(renewal, fetched).await;
    }
    let future = crate::vodserve::ChildMediaRequest {
        role: "video".into(),
        rendition: ids.video,
        kind: "segment".into(),
        object: "12.m4s".into(),
    };
    let pending = fixture
        .state
        .transcode
        .segment_for_publication_role_before(
            &session,
            "seg00012.m4s",
            Some(&future),
            Instant::now() + Duration::from_millis(20),
        )
        .await
        .expect("resolve unpublished split object");
    assert!(matches!(
        pending,
        crate::transcode::SegmentPublication::Pending(_)
    ));
}

#[tokio::test]
async fn public_delete_refuses_visibility_when_settlement_slots_are_saturated() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "delete-slot-unrelated").await;
    let slots = Arc::new(tokio::sync::Semaphore::new(1));
    let held = Arc::clone(&slots)
        .acquire_owned()
        .await
        .expect("hold only DELETE settlement slot");
    let status = delete_with_slots(
        fixture.state.clone(),
        uuid::Uuid::new_v4().to_string(),
        slots,
        Instant::now() + Duration::from_millis(10),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    drop(held);
}

/// One client instance across a drain-release exchange, so the ascending
/// sequences are judged against each other rather than being waved through
/// as a new instance.
fn drain_control_request(
    generation: String,
    sequence: u64,
) -> crate::playback_control::ControlRequestV1 {
    crate::playback_control::ControlRequestV1 {
        intent: None,
        protocol: crate::playback_control::PROTOCOL_V1.to_owned(),
        generation,
        control_epoch: 1,
        client_instance_id: "6f1c2f8e-4a3b-4d5e-9f60-71a2b3c4d5e6".to_owned(),
        sequence,
        demand: crate::playback_control::PlaybackDemand::Active,
        position_ms: 1_000,
        buffered_from_ms: Some(0),
        buffered_through_ms: 10_000,
        playback_rate: 1.0,
        render_state: crate::playback_control::RenderState::Rendering,
        seek_target_ms: None,
        observed_download_bps: None,
        selection: crate::playback_control::ClientSelection {
            quality: crate::playback_control::QualitySelection::Auto {
                height: None,
                candidate_id: None,
            },
            audio_track: None,
            subtitle: crate::playback_control::SubtitleSelection {
                mode: crate::playback_control::SubtitleMode::Off,
                track: None,
            },
            audio_offset_ms: 0,
            codec: crate::playback_control::CodecPolicy::Auto,
            dynamic_range: crate::playback_control::DynamicRangePolicy::Auto,
        },
        capabilities: Some(crate::playback_control::DynamicCapabilities {
            presentation_target: None,
            decoder_caps: None,
            platform: crate::playback_control::ClientPlatform::Web,
            max_height: 1080,
            codecs: vec![crate::playback_control::CodecPolicy::H264],
            dynamic_ranges: vec![crate::playback_control::DynamicRangePolicy::Sdr],
            dual_player_preparation: false,
        }),
        observation: None,
        acknowledgement: None,
        supported_actions: None,
    }
}

/// A `switched` on a draining predecessor releases it, and only on an
/// exchange that was actually accepted.
///
/// Every assertion here corresponds to a way the first placement of this
/// hook was wrong. It ran before the exchange, so the packet reporting the
/// switch was answered `410 session_ended` — hence the status assertion,
/// which is not incidental. It ran on every packet that named the state,
/// accepted or not — hence the refused case, because a refused exchange
/// proves nothing about what reached a screen. And it lived in
/// `control_inner`, which a relayed request never reaches — hence this
/// test entering through `control_authorized`, the relay's own door, so
/// that moving the hook back out of `control_local` fails here.
#[tokio::test]
async fn a_switch_releases_the_drain_through_the_relay_and_only_when_accepted() {
    let dir = crate::test_tempdir().expect("state dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    let user = fixture
        .store
        .create_user("drain-release", "hash", false)
        .await
        .expect("drain release user");
    let recipe_json = crate::media_sessions::takeover_eligible_route(&session_id, &generation)
        .recipe_json
        .replace("\"user_id\":7", &format!("\"user_id\":{}", user.id));
    let start = StartResponse {
        hdr10plus: None,
        processed_upgrade: None,
        enhancement: None,
        effective_processing: None,
        delivered_audio: None,
        quality_catalog_status: None,
        display_aware_auto_protocol: Some("route-v1".to_owned()),
        quality_candidate_id: None,
        quality_candidates: None,
        measured_candidate_outputs: None,
        session_id: session_id.clone(),
        playlist_url: format!("/api/v1/hls/{session_id}/index.m3u8"),
        duration_ms: Some(60_000),
        start_seconds: 0.0,
        media_origin_ms: Some(0),
        height: 720,
        encoder: "software".to_owned(),
        vod: false,
        startup_seek_ready_ms: None,
        ladder: vec![],
        prior_kbps: None,
        delivered_dynamic_range: Some("sdr".to_owned()),
        delivered_dolby_vision_profile: None,
        delivered_hdr10plus: None,
        control: crate::playback_control::ControlBootstrap::new(
            &session_id,
            &generation,
            1,
            crate::playback_control::ROLLING_LEASE_TIMEOUT_MS,
        ),
        plan_notes: Vec::new(),
    };
    let now_ms = unix_ms();
    activate_ready(
        &fixture.store,
        MediaSessionActivation {
            expected_desired_revision: None,
            incarnation_id: generation.clone(),
            session_id: session_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "drain-release".to_owned(),
            recovery_epoch: "drain-release".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: fixture.state.node_id.clone(),
            lease_expires_at_ms: now_ms.saturating_add(60_000),
            recipe_json: recipe_json.clone(),
            response_json: serde_json::to_string(&start).expect("start response"),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms,
        },
    )
    .await;

    // The drain is put on the row the way production puts it there: by
    // committing a successor. Setting the column by hand would test the
    // hook against a state the store never produces.
    let successor_incarnation = uuid::Uuid::new_v4().to_string();
    let successor_session = uuid::Uuid::new_v4().to_string();
    fixture
        .store
        .prepare_media_session(&plurx_core::domain::MediaSessionPreparation {
            quality_cancellation_key: None,
            expected_desired_revision: None,
            incarnation_id: successor_incarnation.clone(),
            session_id: successor_session.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "drain-release".to_owned(),
            expected_predecessor_incarnation_id: generation.clone(),
            expected_predecessor_owner_node_id: fixture.state.node_id.clone(),
            expected_predecessor_owner_epoch: 1,
            request_fingerprint: "b".repeat(64),
            owner_node_id: fixture.state.node_id.clone(),
            recipe_json,
            response_json: serde_json::to_string(&start).expect("successor response"),
            media_origin_ms: 0,
            now_ms,
            deadline_ms: now_ms.saturating_add(60_000),
        })
        .await
        .expect("stage successor")
        .expect("staging wins");
    fixture
        .store
        .commit_media_session_preparation(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
            "drain-release",
            &plurx_core::domain::MediaSessionPreparationCommitRequest {
                expected_desired_revision: None,
                staged_incarnation_id: successor_incarnation.clone(),
                expected_predecessor_owner_node_id: fixture.state.node_id.clone(),
                expected_predecessor_owner_epoch: 1,
                now_ms,
                lease_expires_at_ms: now_ms.saturating_add(60_000),
                control_receipt: None,
            },
        )
        .await
        .expect("commit successor")
        .expect("commit wins");

    let draining = fixture
        .store
        .media_session_route(&session_id)
        .await
        .expect("predecessor route")
        .expect("the predecessor keeps serving while it drains");
    assert_eq!(draining.state, "active");
    assert!(
        draining.drain_deadline_ms.is_some(),
        "the commit is what puts the predecessor into its drain",
    );

    let switched = || crate::playback_control::ActionAcknowledgement {
        action_id: uuid::Uuid::new_v4().to_string(),
        state: crate::playback_control::AcknowledgementState::Switched,
        buffered_through_ms: None,
        committed_media_origin_ms: None,
        first_frame_unix_ms: Some(unix_ms()),
    };

    // A refused exchange: the generation names an incarnation this route
    // is not on, so the relay's own fence answers before any acceptance.
    let mut refused = drain_control_request(generation.clone(), 1);
    refused.acknowledgement = Some(switched());
    let response = crate::http::internal_media_sessions::control_authorized(
        fixture.state.clone(),
        crate::playback_control::ControlRelayRequest {
            session_id: session_id.clone(),
            generation: uuid::Uuid::new_v4().to_string(),
            expected_owner_node_id: fixture.state.node_id.clone(),
            expected_owner_epoch: 1,
            deadline_unix_ms: unix_ms().saturating_add(4_000),
            control: refused,
        },
    )
    .await;
    assert!(
        !response.status().is_success(),
        "a control naming another generation is refused",
    );
    assert_eq!(
        fixture
            .store
            .media_session_route(&session_id)
            .await
            .expect("route after refusal")
            .map(|route| route.state),
        Some("active".to_owned()),
        "a refused exchange proves nothing about what reached a screen, \
         and must not end the stream the client is still watching",
    );

    // An accepted exchange carrying no acknowledgement is ordinary
    // traffic on a draining route, and leaves the drain alone.
    let response = crate::http::internal_media_sessions::control_authorized(
        fixture.state.clone(),
        crate::playback_control::ControlRelayRequest {
            session_id: session_id.clone(),
            generation: generation.clone(),
            expected_owner_node_id: fixture.state.node_id.clone(),
            expected_owner_epoch: 1,
            deadline_unix_ms: unix_ms().saturating_add(4_000),
            control: drain_control_request(generation.clone(), 1),
        },
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        fixture
            .store
            .media_session_route(&session_id)
            .await
            .expect("route after silent exchange")
            .map(|route| route.state),
        Some("active".to_owned()),
        "the drain runs its window unless a client says it is done with it",
    );

    // And the exchange that does say so: answered, then released. Spaced
    // past `MIN_CONTROL_INTERVAL`, which the previous exchange has just
    // started; a rate-limited packet is refused, and a refusal is what the
    // case above is already about.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut releasing = drain_control_request(generation.clone(), 2);
    releasing.acknowledgement = Some(switched());
    let response = crate::http::internal_media_sessions::control_authorized(
        fixture.state.clone(),
        crate::playback_control::ControlRelayRequest {
            session_id: session_id.clone(),
            generation: generation.clone(),
            expected_owner_node_id: fixture.state.node_id.clone(),
            expected_owner_epoch: 1,
            deadline_unix_ms: unix_ms().saturating_add(4_000),
            control: releasing,
        },
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the packet that reports the switch is answered; ending the row \
         ahead of it is what answered it 410",
    );
    let released = fixture
        .store
        .media_session_route(&session_id)
        .await
        .expect("route after the switch")
        .expect("the row is still readable once it has ended");
    assert_eq!(released.state, "ended");
    assert_eq!(released.terminal_reason.as_deref(), Some("superseded"));
}

#[tokio::test]
async fn terminal_control_cancellation_and_reaper_preserve_one_durable_reply() {
    let dir = crate::test_tempdir().expect("state dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    let user = fixture
        .store
        .create_user("terminal-cancellation", "hash", false)
        .await
        .expect("terminal cancellation user");
    let recipe = RemoteStartRequest {
        retained_output: None,
        retained_output_receiver: None,
        candidate_catalog: None,
        candidate_id: None,
        presentation_target: None,
        decoder_caps: None,
        protocol_version: crate::media_pool::PROTOCOL_VERSION,
        incarnation_id: generation.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: user.id,
        },
        source_size: 1,
        source_mtime: 1,
        typeless_playlist: true,
        library_channel: None,
        request: crate::transcode::SessionRequest {
            subtitle_burn_pq: false,
            split_audio: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            source_telemetry: None,
            speaker_atmos_source: None,
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            control_sequence: None,
            file_id: fixture.file_id(),
            playback_id: "terminal-cancellation".to_owned(),
            request_id: Some(generation.clone()),
            automatic: true,
            previous_session_id: None,
            reopen_reason: None,
            kind: crate::transcode::SessionKind::Transcode { height: 720 },
            start_seconds: 0.0,
            audio_index: None,
            audio_delivery: None,
            audio_claim: None,
            subtitle_burn: None,
            audio_offset_ms: 0,
            hdr10: false,
            presentation: crate::transcode::Presentation::Live,
            block_budget_secs: None,
            transport: None,
        },
    };
    let start = StartResponse {
        hdr10plus: None,
        processed_upgrade: None,
        enhancement: None,
        effective_processing: None,
        delivered_audio: None,
        quality_catalog_status: None,
        display_aware_auto_protocol: Some("route-v1".to_owned()),
        quality_candidate_id: None,
        quality_candidates: None,
        measured_candidate_outputs: None,
        session_id: session_id.clone(),
        playlist_url: format!("/api/v1/hls/{session_id}/index.m3u8"),
        duration_ms: Some(60_000),
        start_seconds: 0.0,
        media_origin_ms: Some(0),
        height: 720,
        encoder: "software".to_owned(),
        vod: false,
        startup_seek_ready_ms: None,
        ladder: vec![],
        prior_kbps: None,
        delivered_dynamic_range: Some("sdr".to_owned()),
        delivered_dolby_vision_profile: None,
        delivered_hdr10plus: None,
        control: crate::playback_control::ControlBootstrap::new(
            &session_id,
            &generation,
            1,
            crate::playback_control::ROLLING_LEASE_TIMEOUT_MS,
        ),
        plan_notes: Vec::new(),
    };
    let now_ms = unix_ms();
    let route = activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: generation.clone(),
            session_id: session_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "terminal-cancellation".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: fixture.state.node_id.clone(),
            lease_expires_at_ms: now_ms.saturating_add(60_000),
            recipe_json: serde_json::to_string(&recipe).expect("recipe"),
            response_json: serde_json::to_string(&start).expect("start response"),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms,
        },
    )
    .await;
    let request = crate::playback_control::ControlRequestV1 {
        intent: None,
        protocol: crate::playback_control::PROTOCOL_V1.to_owned(),
        generation: generation.clone(),
        control_epoch: 1,
        client_instance_id: uuid::Uuid::new_v4().to_string(),
        sequence: 1,
        demand: crate::playback_control::PlaybackDemand::End,
        position_ms: 1_000,
        buffered_from_ms: Some(0),
        buffered_through_ms: 10_000,
        playback_rate: 0.0,
        render_state: crate::playback_control::RenderState::Ended,
        seek_target_ms: None,
        observed_download_bps: None,
        selection: crate::playback_control::ClientSelection {
            quality: crate::playback_control::QualitySelection::Auto {
                height: None,
                candidate_id: None,
            },
            audio_track: None,
            subtitle: crate::playback_control::SubtitleSelection {
                mode: crate::playback_control::SubtitleMode::Off,
                track: None,
            },
            audio_offset_ms: 0,
            codec: crate::playback_control::CodecPolicy::Auto,
            dynamic_range: crate::playback_control::DynamicRangePolicy::Auto,
        },
        capabilities: Some(crate::playback_control::DynamicCapabilities {
            presentation_target: None,
            decoder_caps: None,
            platform: crate::playback_control::ClientPlatform::Apple,
            max_height: 1080,
            codecs: vec![crate::playback_control::CodecPolicy::H264],
            dynamic_ranges: vec![crate::playback_control::DynamicRangePolicy::Sdr],
            dual_player_preparation: false,
        }),
        observation: None,
        acknowledgement: None,
        supported_actions: None,
    };

    // A future discarded before owner-local admission must not enqueue or
    // mutate anything later.
    drop(control_local(
        &fixture.state,
        &route,
        request.clone(),
        i64::MAX,
    ));
    assert_eq!(
        fixture
            .store
            .media_session_route(&session_id)
            .await
            .expect("route after unpolled control")
            .map(|route| route.state),
        Some("active".to_owned())
    );
    assert!(fixture
        .store
        .media_session_terminal_ack(&session_id, unix_ms())
        .await
        .expect("ack after unpolled control")
        .is_none());

    let pause = fixture.pause_control_after_acceptance();
    let control = tokio::spawn({
        let state = fixture.state.clone();
        let route = route.clone();
        let request = request.clone();
        async move { control_local(&state, &route, request, i64::MAX).await }
    });
    let held = pause.reached().await;

    let retry_a = tokio::spawn({
        let state = fixture.state.clone();
        let route = route.clone();
        let request = request.clone();
        async move { control_local(&state, &route, request, i64::MAX).await }
    });
    let retry_b = tokio::spawn({
        let state = fixture.state.clone();
        let route = route.clone();
        let request = request.clone();
        async move { control_local(&state, &route, request, i64::MAX).await }
    });
    tokio::task::yield_now().await;

    // Run the production reaper verdict after actor End but before the
    // final status join, with two exact retries also attached. All three
    // waiters must share the one actor-installed continuation, and the
    // reaper must not mistake the retired actor for abandoned cleanup.
    assert!(fixture.reaper_pass_keeps_worker(&session_id).await);
    assert!(fixture.worker_is_registered(&session_id).await);
    control.abort();
    assert!(matches!(control.await, Err(error) if error.is_cancelled()));
    held.release();

    let retry_a = retry_a.await.expect("first retry task");
    let retry_b = retry_b.await.expect("second retry task");
    assert_eq!(retry_a.status(), StatusCode::OK);
    assert_eq!(retry_b.status(), StatusCode::OK);
    let retry_a = axum::body::to_bytes(retry_a.into_body(), 64 * 1024)
        .await
        .expect("first retry body");
    let retry_b = axum::body::to_bytes(retry_b.into_body(), 64 * 1024)
        .await
        .expect("second retry body");
    assert_eq!(retry_a, retry_b, "exact retries share one terminal result");

    let acknowledgement = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(acknowledgement) = fixture
                .store
                .media_session_terminal_ack(&session_id, unix_ms())
                .await
                .expect("terminal acknowledgement")
            {
                break acknowledgement;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("accepted End continuation must commit after HTTP cancellation");
    assert_eq!(acknowledgement.sequence, 1);
    assert_eq!(
        fixture
            .store
            .media_session_route(&session_id)
            .await
            .expect("settled terminal route")
            .map(|route| route.state),
        Some("ended".to_owned())
    );
}

#[tokio::test]
async fn settled_rolling_and_vod_routes_replay_the_durable_terminal_ack() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "unrelated-worker").await;
    let user = fixture
        .store
        .create_user("terminal-replay", "hash", false)
        .await
        .expect("terminal replay user");

    for (label, presentation, lease_timeout_ms, producer_state, admitted) in [
        (
            "rolling",
            crate::transcode::Presentation::Live,
            crate::playback_control::ROLLING_LEASE_TIMEOUT_MS,
            "exited",
            None,
        ),
        (
            "vod",
            crate::transcode::Presentation::Vod,
            crate::playback_control::VOD_LEASE_TIMEOUT_MS,
            "complete",
            Some(true),
        ),
        (
            "vod-candidate",
            crate::transcode::Presentation::Vod,
            crate::playback_control::VOD_LEASE_TIMEOUT_MS,
            "complete",
            Some(true),
        ),
        (
            "vod-remote-candidate",
            crate::transcode::Presentation::Vod,
            crate::playback_control::VOD_LEASE_TIMEOUT_MS,
            "complete",
            Some(true),
        ),
    ] {
        let candidate_id = label
            .ends_with("candidate")
            .then_some(plurx_core::playback::candidate::CandidateId([0x12; 16]));
        let session_id = uuid::Uuid::new_v4().to_string();
        let generation = uuid::Uuid::new_v4().to_string();
        let client_instance_id = uuid::Uuid::new_v4().to_string();
        let recipe = RemoteStartRequest {
            retained_output: None,
            retained_output_receiver: None,
            candidate_catalog: None,
            candidate_id: None,
            presentation_target: None,
            decoder_caps: None,
            protocol_version: crate::media_pool::PROTOCOL_VERSION,
            incarnation_id: generation.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            source_size: 1,
            source_mtime: 1,
            typeless_playlist: true,
            library_channel: None,
            request: crate::transcode::SessionRequest {
                subtitle_burn_pq: false,
                split_audio: false,
                vod_copy_layout: None,
                rolling_hls_layout: None,
                source_telemetry: None,
                speaker_atmos_source: None,
                dv_processing_destination: None,
                retain_output: None,
                dv_refit_digest: None,
                continuous_media: None,
                quality_catalog: None,
                candidate_context: None,
                accepted_processed_ask: None,
                hdr10plus_known_peak: false,
                vod_only: false,
                passive_vod: false,
                finite_bitrate_limit_bps: None,
                control_sequence: None,
                file_id: fixture.file_id(),
                playback_id: format!("terminal-{label}"),
                request_id: Some(generation.clone()),
                automatic: true,
                previous_session_id: None,
                reopen_reason: None,
                kind: crate::transcode::SessionKind::Transcode { height: 720 },
                start_seconds: 0.0,
                audio_index: None,
                audio_delivery: None,
                audio_claim: None,
                subtitle_burn: None,
                audio_offset_ms: 0,
                hdr10: false,
                presentation,
                block_budget_secs: None,
                transport: None,
            },
        };
        let start = StartResponse {
            hdr10plus: None,
            processed_upgrade: None,
            enhancement: None,
            effective_processing: None,
            delivered_audio: None,
            quality_catalog_status: None,
            display_aware_auto_protocol: Some("route-v1".to_owned()),
            quality_candidate_id: None,
            quality_candidates: None,
            measured_candidate_outputs: None,
            session_id: session_id.clone(),
            playlist_url: format!("/api/v1/hls/{session_id}/index.m3u8"),
            duration_ms: Some(60_000),
            start_seconds: 0.0,
            media_origin_ms: Some(0),
            height: 720,
            encoder: "software".to_owned(),
            vod: label.starts_with("vod"),
            ladder: vec![],
            startup_seek_ready_ms: None,
            prior_kbps: None,
            delivered_dynamic_range: Some("sdr".to_owned()),
            delivered_dolby_vision_profile: None,
            delivered_hdr10plus: None,
            control: crate::playback_control::ControlBootstrap::new(
                &session_id,
                &generation,
                1,
                lease_timeout_ms,
            ),
            plan_notes: Vec::new(),
        };
        let now_ms = unix_ms();
        let route = activate_ready(
            &fixture.store,
            MediaSessionActivation {
                recovery_epoch: String::new(),
                expected_desired_revision: None,
                incarnation_id: generation.clone(),
                session_id: session_id.clone(),
                principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                    user_id: user.id,
                },
                playback_id: format!("terminal-{label}"),
                expected_predecessor_incarnation_id: None,
                fence_predecessor: false,
                request_id: None,
                request_fingerprint: "a".repeat(64),
                owner_node_id: if label == "vod-remote-candidate" {
                    "remote-owner".to_owned()
                } else {
                    fixture.state.node_id.clone()
                },
                lease_expires_at_ms: now_ms.saturating_add(60_000),
                recipe_json: serde_json::to_string(&recipe).expect("recipe"),
                response_json: serde_json::to_string(&start).expect("start response"),
                publication_ready_at_ms: 0,
                media_origin_ms: 0,
                now_ms,
            },
        )
        .await;
        if label == "vod-remote-candidate" {
            // Exercise public ingress routing, not just a serde roundtrip.
            // The fixture has no remote transport: reaching that precise
            // peer error proves structural validation forwarded the ask
            // rather than applying the local unsupported-route refusal.
            let mut ask = drain_control_request(generation.clone(), 1);
            ask.selection.quality = crate::playback_control::QualitySelection::Auto {
                height: None,
                candidate_id,
            };
            ask.capabilities
                .as_mut()
                .expect("fixture capabilities")
                .decoder_caps = Some(crate::playback_control::DecoderCapsSnapshot {
                revision: 4,
                video: vec![],
            });
            let response = control_inner(
                fixture.state.clone(),
                session_id.clone(),
                Bytes::from(serde_json::to_vec(&ask).expect("valid parser-floor test fixture")),
                unix_ms().saturating_add(4_000),
            )
            .await;
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
                .await
                .expect("valid parser-floor test fixture");
            let error: crate::playback_control::ControlErrorBody =
                serde_json::from_slice(&bytes).expect("valid parser-floor test fixture");
            assert_eq!(
                error.message,
                "the owning media worker did not answer the control exchange"
            );
            assert_eq!(
                fixture
                    .store
                    .media_session_route(&session_id)
                    .await
                    .expect("valid parser-floor test fixture")
                    .expect("valid parser-floor test fixture")
                    .state,
                "active"
            );
            continue;
        }
        let request = crate::playback_control::ControlRequestV1 {
            intent: None,
            protocol: crate::playback_control::PROTOCOL_V1.to_owned(),
            generation: generation.clone(),
            control_epoch: 1,
            client_instance_id: client_instance_id.clone(),
            sequence: 7,
            demand: crate::playback_control::PlaybackDemand::End,
            position_ms: 1_000,
            buffered_from_ms: Some(0),
            buffered_through_ms: 10_000,
            playback_rate: 0.0,
            render_state: crate::playback_control::RenderState::Ended,
            seek_target_ms: None,
            observed_download_bps: None,
            selection: crate::playback_control::ClientSelection {
                quality: crate::playback_control::QualitySelection::Auto {
                    height: None,
                    candidate_id,
                },
                audio_track: None,
                subtitle: crate::playback_control::SubtitleSelection {
                    mode: crate::playback_control::SubtitleMode::Off,
                    track: None,
                },
                audio_offset_ms: 0,
                codec: crate::playback_control::CodecPolicy::Auto,
                dynamic_range: crate::playback_control::DynamicRangePolicy::Auto,
            },
            // Legacy retries may omit capabilities. A newer retry can
            // report decoder loss; terminal replay must still precede
            // unsupported owner dispatch and retain accepted telemetry.
            capabilities: candidate_id.map(|_| {
                let mut caps = drain_control_request(generation.clone(), 1)
                    .capabilities
                    .expect("fixture capabilities");
                caps.decoder_caps = Some(crate::playback_control::DecoderCapsSnapshot {
                    revision: 4,
                    video: vec![],
                });
                caps
            }),
            observation: None,
            acknowledgement: None,
            supported_actions: None,
        };
        let terminal_time_ms = unix_ms();
        let terminal = crate::playback_control::ControlResponseV1 {
            protocol: crate::playback_control::PROTOCOL_V1.to_owned(),
            generation: generation.clone(),
            control_epoch: 1,
            accepted_sequence: request.sequence,
            server_time_unix_ms: terminal_time_ms,
            lease: crate::playback_control::PlaybackLeaseView {
                state: "ended".to_owned(),
                renew_after_ms: crate::playback_control::NEXT_EXCHANGE_MS,
                expires_at_unix_ms: terminal_time_ms,
            },
            delivery: crate::playback_control::DeliveryView {
                presentation: if label.starts_with("vod") {
                    "vod".to_owned()
                } else {
                    "live-recovery".to_owned()
                },
                producer_state: producer_state.to_owned(),
                produced_through_ms: Some(60_000),
                fetched_through_ms: 10_000,
                delivered_bps: None,
                delivered_idle_ms: None,
                recent_producer_speed: None,
                client_runway_ms: 9_000,
                admitted,
                producer_decision: None,
                hold_reason: None,
                subtitle_readiness: None,
                subtitle_revision: None,
                preparation: None,
                owner_node_hash: "n-0123456789abcdef".to_owned(),
                owner_epoch: 1,
            },
            effective_selection: crate::playback_control::EffectiveSelection {
                audio_alternates: false,
                candidate_id,
                quality_auto: true,
                height: 720,
                audio_track: None,
                subtitle_burn: None,
                audio_offset_ms: 0,
                codec: "server_selected".to_owned(),
                dynamic_range: Some("sdr".to_owned()),
            },
            action: crate::playback_control::ControlAction::None,
        };
        let acknowledgement = MediaSessionTerminalAck {
            incarnation_id: generation.clone(),
            session_id: session_id.clone(),
            owner_node_id: route.owner_node_id.clone(),
            owner_epoch: route.owner_epoch,
            client_instance_id,
            sequence: i64::try_from(request.sequence).expect("bounded sequence"),
            request_fingerprint: request
                .fingerprint()
                .expect("valid terminal request fingerprint"),
            response_json: serde_json::to_string(&RetainedTerminalResponse {
                platform: crate::playback_control::ClientPlatform::Apple,
                response: terminal.clone(),
            })
            .expect("terminal response"),
            expires_at_ms: terminal_time_ms.saturating_add(60_000),
            updated_at_ms: terminal_time_ms,
        };
        let faults = TerminalCommitFaults::default();
        let injected = if label == "rolling" {
            &faults.fail_before_commit
        } else {
            &faults.fail_after_commit
        };
        injected.store(1, std::sync::atomic::Ordering::Release);
        let terminal_store: Arc<dyn plurx_core::store::Store> = fixture.store.clone();
        assert!(
            persist_terminal_ack_with_faults(terminal_store, acknowledgement, Some(&faults),).await,
            "{label} terminal acknowledgement resolves the injected Store failure"
        );
        assert_eq!(
            injected.load(std::sync::atomic::Ordering::Acquire),
            0,
            "{label} consumed its injected before/after-commit failure"
        );
        let retained = terminal_ack_replay(
            &fixture.state,
            &route,
            &request,
            unix_ms().saturating_add(4_000),
        )
        .await
        .expect("terminal acknowledgement lookup")
        .expect("exact terminal acknowledgement");
        assert_eq!(
            retained.platform,
            Some(crate::playback_control::ClientPlatform::Apple),
            "{label} replay must retain the originally accepted platform"
        );
        let body = Bytes::from(serde_json::to_vec(&request).expect("terminal request"));
        let response = control_inner(
            fixture.state.clone(),
            session_id,
            body,
            unix_ms().saturating_add(4_000),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "{label} replay");
        let response_body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("bounded terminal replay body");
        assert_eq!(
            serde_json::from_slice::<crate::playback_control::ControlResponseV1>(&response_body,)
                .expect("decode terminal replay"),
            terminal,
            "{label} replay must return the exact durable acknowledgement"
        );
        let mut changed_payload = request.clone();
        changed_payload.position_ms += 1;
        let changed_response = control_inner(
            fixture.state.clone(),
            route.session_id.clone(),
            Bytes::from(serde_json::to_vec(&changed_payload).expect("changed terminal request")),
            unix_ms().saturating_add(4_000),
        )
        .await;
        assert_eq!(
            changed_response.status(),
            StatusCode::GONE,
            "{label} cannot reuse the terminal sequence for a changed payload"
        );
    }
}

#[test]
fn native_http_cannot_select_service_vod_only_policy() {
    let public: CreateSession = serde_json::from_value(
        serde_json::json!({"playback_id":"native", "vod_only":true, "passive_vod":true}),
    )
    .expect("native body");
    let request = public.into_request(1, 360);
    assert!(!request.vod_only);
    assert!(!request.passive_vod);
}

#[tokio::test]
async fn passive_vod_owner_loop_retains_dormant_route_and_http_terminal_fences_expiry() {
    let dir = crate::test_tempdir().expect("owner integration base");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "unused-rolling-fixture").await;
    let id = uuid::Uuid::new_v4().to_string();
    let _owner = install_vod_http_session(&fixture, dir.path(), &id).await;
    activate_fixture_route(&fixture, &id, "passive-owner-player").await;
    let vod = fixture.state.transcode.vod_for_test();
    vod.install_passive_grant_for_test(
        &id,
        "user",
        "passive-owner-player",
        "passive-owner-request",
    )
    .await;
    vod.force_reader_idle_for_test(&id).await;
    vod.maintain().await;
    assert_eq!(vod.active_sessions().await, 0);
    assert!(vod.delivery_infos().await.is_empty());
    assert_eq!(vod.frontier_ms(&id).await, Some(0));
    let loop_task = tokio::spawn(crate::media_sessions::lease_loop(
        crate::media_session_deps(&fixture.state),
        fixture.state.cluster.clone(),
    ));
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let route = fixture
        .store
        .media_session_route(&id)
        .await
        .expect("route read")
        .expect("route");
    assert_eq!(
        route.state, "active",
        "missing reader must not trigger stale settlement"
    );
    assert_eq!(route.owner_epoch, 1);
    assert!(
        vod.passive_presence_for_test(
            &id,
            "user",
            "passive-owner-player",
            "passive-owner-request",
        )
            .await
    );
    assert_eq!(vod.active_sessions().await, 0);
    vod.expire_passive_grant_for_test(&id).await;
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let route = fixture
                .store
                .media_session_route(&id)
                .await
                .expect("passive test fixture")
                .expect("passive test fixture");
            if route.state == "ended" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("expired grant settles through real owner loop");
    assert!(
        !vod.passive_presence_for_test(
            &id,
            "user",
            "passive-owner-player",
            "passive-owner-request",
        )
            .await
    );
    assert!(matches!(
        vod_resurrected_before(&fixture.state, &id, Instant::now() + Duration::from_secs(2)).await,
        VodResurrection::Ended
    ));
    loop_task.abort();
    let _ = loop_task.await;
}

/// Regression (Hisense U7, 2026-12-08): a VOD start fell back to the rolling
/// engine, and its copy producer failed before its first publication. The
/// worker retired, but nothing ended the durable route. Its recipe was
/// takeover-eligible, so the owner's lease loop held it active for a
/// takeover that this live owner never makes and that would only rerun the
/// same recipe, and every request answered a retryable 503 for as long as the
/// route stayed in owner transition.
///
/// Two takeover-eligible rolling routes this node owns, neither with a
/// worker. One generation's producer failed terminally; the other's worker is
/// simply gone, which is what node loss looks like to its owner. Requests on
/// both keep arriving the whole time, as a retrying client's do, and each one
/// holds a resurrection marker while it reads the route. The owner's lease
/// loop must end the failed route, so its requests read `media_session_ended`,
/// and must leave the other one active for a survivor, with its requests
/// still answered by the retryable 503 rather than a terminal 410.
#[tokio::test]
async fn rolling_terminal_producer_failure_ends_its_route_but_owner_loss_still_waits_for_takeover()
{
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "unused-rolling-fixture").await;
    let user = fixture
        .store
        .create_user("rolling-failure-viewer", "hash", false)
        .await
        .expect("fixture user");
    let principal =
        plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id };
    let activate = |playback: &'static str| {
        let session_id = uuid::Uuid::new_v4().to_string();
        let incarnation_id = uuid::Uuid::new_v4().to_string();
        let recipe_json =
            crate::media_sessions::takeover_eligible_route(&session_id, &incarnation_id)
                .recipe_json
                .replace("\"user_id\":7", &format!("\"user_id\":{}", user.id));
        let now_ms = unix_ms();
        let activation = MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: incarnation_id.clone(),
            session_id: session_id.clone(),
            principal: principal.clone(),
            playback_id: playback.to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: fixture.state.node_id.clone(),
            lease_expires_at_ms: now_ms.saturating_add(60_000),
            recipe_json,
            response_json: serde_json::json!({
                "playlist_url": format!("/api/v1/hls/{session_id}/index.m3u8"),
            })
            .to_string(),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms,
        };
        let store = Arc::clone(&fixture.store);
        async move { activate_ready(&store, activation).await }
    };
    let failed = activate("rolling-terminal-failure").await;
    let orphaned = activate("rolling-owner-loss").await;
    // What the prepublication executor records on the actor's Fail decision.
    fixture
        .state
        .transcode
        .record_rolling_terminal_failure_for_test(&failed.incarnation_id, failed.owner_epoch);

    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let answers = Arc::new(std::sync::Mutex::new(Vec::<(String, StatusCode, &'static str)>::new()));
    let requests = {
        let state = fixture.state.clone();
        let ids = [failed.session_id.clone(), orphaned.session_id.clone()];
        let stop = Arc::clone(&stop);
        let answers = Arc::clone(&answers);
        tokio::spawn(async move {
            while !stop.load(std::sync::atomic::Ordering::Acquire) {
                for id in &ids {
                    let answer = continuous_family_local_before(
                        &state,
                        id,
                        Instant::now() + Duration::from_secs(20),
                    )
                    .await;
                    let (status, code) = match answer {
                        Err(ApiError::Typed { status, code, .. }) => (status, code),
                        Err(other) => panic!("{id}: unexpected refusal {other:?}"),
                        Ok(_) => panic!("{id}: a route with no worker served media"),
                    };
                    answers
                        .lock()
                        .expect("answers")
                        .push((id.clone(), status, code));
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
    };
    let loop_task = tokio::spawn(crate::media_sessions::lease_loop(
        crate::media_session_deps(&fixture.state),
        fixture.state.cluster.clone(),
    ));
    let route_state = |session_id: String| {
        let store = Arc::clone(&fixture.store);
        async move {
            store
                .media_session_route(&session_id)
                .await
                .expect("route read")
                .expect("route")
                .state
        }
    };
    tokio::time::timeout(Duration::from_secs(12), async {
        while route_state(failed.session_id.clone()).await != "ended" {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the owner's lease loop ends a route whose producer failed for good");
    // One more full lease tick with requests still arriving: owner loss is
    // not a producer verdict, so that route stays for a survivor to claim.
    tokio::time::sleep(
        plurx_core::cluster::timing::media::LEASE_INTERVAL + Duration::from_millis(500),
    )
    .await;
    assert_eq!(route_state(orphaned.session_id.clone()).await, "active");
    stop.store(true, std::sync::atomic::Ordering::Release);
    requests.await.expect("request loop");
    loop_task.abort();
    let _ = loop_task.await;

    let answers = answers.lock().expect("answers");
    let ended_at = answers
        .iter()
        .position(|(id, status, code)| {
            *id == failed.session_id
                && *status == StatusCode::GONE
                && *code == "media_session_ended"
        })
        .expect("requests on the failed route read its terminal row");
    for (id, status, code) in &answers[..ended_at] {
        assert_eq!(
            (*status, *code),
            (StatusCode::SERVICE_UNAVAILABLE, "vod_resurrection_unavailable"),
            "{id}: before its route ends, a rolling route is never rebuilt or refused for good"
        );
    }
    for (id, status, code) in &answers[ended_at..] {
        let expected = if *id == failed.session_id {
            (StatusCode::GONE, "media_session_ended")
        } else {
            (StatusCode::SERVICE_UNAVAILABLE, "vod_resurrection_unavailable")
        };
        assert_eq!((*status, *code), expected, "{id}");
    }
    assert!(
        answers[ended_at..]
            .iter()
            .any(|(id, _, _)| *id == orphaned.session_id),
        "the owner-loss route was asked again after the failed one ended"
    );
}

/// Activate a durable route this node owns, with no worker behind it, for
/// `principal` and the takeover-eligible rolling recipe `edit` adjusts.
async fn activate_owned_rolling_route(
    fixture: &HlsDeliveryFixture,
    principal: &plurx_core::playback_principal::PlaybackPrincipal,
    session_id: &str,
    incarnation_id: &str,
    edit: impl FnOnce(&mut crate::media_sessions::RemoteStartRequest),
) -> MediaSessionRoute {
    let mut recipe: crate::media_sessions::RemoteStartRequest = serde_json::from_str(
        &crate::media_sessions::takeover_eligible_route(session_id, incarnation_id).recipe_json,
    )
    .expect("eligible recipe");
    recipe.principal = principal.clone();
    edit(&mut recipe);
    let now_ms = unix_ms();
    activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: incarnation_id.to_owned(),
            session_id: session_id.to_owned(),
            principal: principal.clone(),
            playback_id: format!("playback-{session_id}"),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: fixture.state.node_id.clone(),
            lease_expires_at_ms: now_ms.saturating_add(60_000),
            recipe_json: serde_json::to_string(&recipe).expect("serialize recipe"),
            response_json: serde_json::json!({
                "playlist_url": format!("/api/v1/hls/{session_id}/index.m3u8"),
            })
            .to_string(),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms,
        },
    )
    .await
}

async fn local_viewer(
    fixture: &HlsDeliveryFixture,
    name: &str,
) -> plurx_core::playback_principal::PlaybackPrincipal {
    let user = fixture
        .store
        .create_user(name, "hash", false)
        .await
        .expect("fixture user");
    plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id }
}

async fn wait_for_route_state(fixture: &HlsDeliveryFixture, session_id: &str, want: &str) -> bool {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let state = fixture
                .store
                .media_session_route(session_id)
                .await
                .expect("route read")
                .expect("route")
                .state;
            if state == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .is_ok()
}

/// The Hisense U7 shape (2026-12-08): a VOD request that fell back to the
/// rolling engine, so its durable recipe still says `presentation: vod` but
/// carries the sealed rolling layout. With its worker gone, a request for it
/// must not try to rebuild it on the VOD engine (a different presentation
/// behind the same URL, and a whole VOD preparation per refused request); it
/// is answered the retryable 503 while the owner's lease settles the route.
#[tokio::test]
async fn vod_request_sealed_into_a_rolling_layout_is_never_rebuilt_as_vod() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "unused-rolling-fixture").await;
    let principal = local_viewer(&fixture, "sealed-layout-viewer").await;
    let session_id = uuid::Uuid::new_v4().to_string();
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    let route =
        activate_owned_rolling_route(&fixture, &principal, &session_id, &incarnation_id, |recipe| {
            recipe.request.presentation = crate::transcode::Presentation::Vod;
            recipe.request.rolling_hls_layout =
                Some(crate::transcode::RollingHlsLayout::FragmentedMuxedV1);
        })
        .await;
    let recipe: crate::media_sessions::RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("durable recipe");
    assert_eq!(
        recipe.request.presentation,
        crate::transcode::Presentation::Vod
    );
    assert_eq!(
        recipe.request.delivery_presentation(),
        crate::transcode::Presentation::Live
    );
    assert_eq!(fixture.state.transcode.test_vod_recipe_resurrections(), 0);

    for _ in 0..3 {
        match continuous_family_local_before(
            &fixture.state,
            &session_id,
            Instant::now() + Duration::from_secs(20),
        )
        .await
        {
            Err(ApiError::Typed { status, code, .. }) => assert_eq!(
                (status, code),
                (StatusCode::SERVICE_UNAVAILABLE, "vod_resurrection_unavailable")
            ),
            Err(other) => panic!("unexpected refusal {other:?}"),
            Ok(_) => panic!("a rolling route with no worker was served"),
        }
    }
    assert_eq!(
        fixture.state.transcode.test_vod_recipe_resurrections(),
        0,
        "a rolling-layout recipe never enters VOD preparation"
    );
}

/// A request restoring a route holds a VOD preparation marker for the length
/// of its route read, and a marker makes the session live for the lease
/// tick: such a route is put in `active`, has no frontier, and is neither
/// renewed nor settled. Here the marker is held across every tick, the
/// limit of a client retrying fast enough. A terminal producer verdict must
/// still take the route out of `live` and end it.
#[tokio::test]
async fn terminal_verdict_ends_its_route_while_a_vod_preparation_marker_names_it() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "unused-rolling-fixture").await;
    let principal = local_viewer(&fixture, "marked-route-viewer").await;
    let session_id = uuid::Uuid::new_v4().to_string();
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    let route =
        activate_owned_rolling_route(&fixture, &principal, &session_id, &incarnation_id, |_| {})
            .await;
    let marker = fixture.state.transcode.begin_vod_preparation(&session_id);
    assert!(fixture
        .state
        .transcode
        .vod_live_or_preparing_session_ids()
        .await
        .contains(&session_id));
    fixture
        .state
        .transcode
        .record_rolling_terminal_failure_for_test(&route.incarnation_id, route.owner_epoch);

    let loop_task = tokio::spawn(crate::media_sessions::lease_loop(
        crate::media_session_deps(&fixture.state),
        fixture.state.cluster.clone(),
    ));
    let ended = wait_for_route_state(&fixture, &session_id, "ended").await;
    loop_task.abort();
    let _ = loop_task.await;
    drop(marker);
    assert!(
        ended,
        "the verdict ends the route even while a preparation marker names it"
    );
}

/// The whole chain on a real rolling generation: its actor decides Fail
/// before first publication, the real prepublication executor applies it and
/// records the verdict, the worker retires, and the owner's lease loop ends
/// the durable route instead of holding its takeover-eligible recipe for a
/// takeover that never comes.
#[tokio::test]
async fn rolling_actor_fail_before_publication_ends_its_durable_route() {
    let dir = crate::test_tempdir().expect("state dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    let mut fixture = HlsDeliveryFixture::publish_actor_managed_route_owner(
        dir.path(),
        &session_id,
        crate::transcode::SessionRecoveryIdentity {
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: 7,
            },
            incarnation_id: incarnation_id.clone(),
            recovery_epoch: String::new(),
        },
    )
    .await;
    let principal = local_viewer(&fixture, "failed-producer-viewer").await;
    let route =
        activate_owned_rolling_route(&fixture, &principal, &session_id, &incarnation_id, |_| {})
            .await;
    assert_eq!(route.owner_epoch, 1, "a started generation's own route");
    assert!(
        fixture
            .state
            .transcode
            .rolling_worker_is_renewable(&session_id)
            .await
    );

    let manager_publication = fixture.spawn_prepublication_executor(&session_id);
    let failed_attempt = fixture.control().current_producer_attempt();
    assert!(
        fixture
            .control()
            .install_producer_decision_for_test(crate::playback_control::ProducerDecision::Fail {
                decision_sequence: 1,
                failed_attempt,
                reason: crate::playback_control::ProducerDecisionReason::Unsupported,
                proposal: None,
                cleanup: crate::playback_control::ProducerFailureCleanup {
                    kind: crate::playback_control::ProducerFailureCleanupKind::ProducerFailureCleanup,
                    cleanup_policy: crate::playback_control::CleanupPolicy::DiscardPrepublication,
                },
            })
            .await,
        "the actor takes the Fail decision"
    );
    manager_publication
        .send(())
        .expect("the executor waits for manager publication");
    tokio::time::timeout(Duration::from_secs(10), async {
        while fixture
            .state
            .transcode
            .rolling_worker_is_renewable(&session_id)
            .await
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the executor applies Fail and the worker retires");
    assert!(
        fixture
            .state
            .transcode
            .rolling_generation_failed_terminally(&incarnation_id, route.owner_epoch),
        "applying Fail recorded the verdict for the exact route generation"
    );

    let loop_task = tokio::spawn(crate::media_sessions::lease_loop(
        crate::media_session_deps(&fixture.state),
        fixture.state.cluster.clone(),
    ));
    let ended = wait_for_route_state(&fixture, &session_id, "ended").await;
    // The settlement that ended the route forgets the verdict once its
    // terminal projection completes, just after the row reads ended.
    let forgotten = tokio::time::timeout(Duration::from_secs(5), async {
        while fixture
            .state
            .transcode
            .rolling_generation_failed_terminally(&incarnation_id, route.owner_epoch)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .is_ok();
    loop_task.abort();
    let _ = loop_task.await;
    assert!(ended, "the owner's lease loop ends the failed generation's route");
    assert!(forgotten, "the settled verdict is forgotten");
}

#[test]
fn effective_processing_report_is_omitted_and_cannot_be_restored_from_wire() {
    let mut wire = serde_json::json!({
        "session_id": "00000000-0000-0000-0000-000000000001",
        "playlist_url": "/api/v1/hls/test/master.m3u8", "duration_ms": null,
        "start_seconds": 0.0, "height": 1080, "encoder": "software", "vod": false,
        "ladder": [], "prior_kbps": null, "delivered_dynamic_range": "hdr10"
    });
    let old: StartResponse = serde_json::from_value(wire.clone()).expect("legacy response");
    assert!(old.effective_processing.is_none());
    assert!(serde_json::to_value(old)
        .expect("serialize")
        .get("effective_processing")
        .is_none());
    wire["effective_processing"] = serde_json::json!({
        "generation": "00000000-0000-0000-0000-000000000001", "hdr10_enhanced": true,
        "fel_contributed": true, "applied_operations": ["RpuColorConversion"]
    });
    let retained: StartResponse = serde_json::from_value(wire).expect("additive response");
    assert!(
        retained.effective_processing.is_none(),
        "durable JSON cannot grant current authority"
    );
}

#[test]
fn delivered_hdr10plus_survives_the_persisted_response_and_older_json_has_no_answer() {
    use plurx_core::playback::hdr10plus_rows::Hdr10PlusDelivered;
    let mut wire = serde_json::json!({
        "session_id": "00000000-0000-0000-0000-000000000001",
        "playlist_url": "/api/v1/hls/test/master.m3u8", "duration_ms": null,
        "start_seconds": 0.0, "height": 2160, "encoder": "copy", "vod": false,
        "ladder": [], "prior_kbps": null, "delivered_dynamic_range": "hdr10"
    });
    let old: StartResponse = serde_json::from_value(wire.clone()).expect("older response");
    assert_eq!(old.delivered_hdr10plus, None, "absent is no answer");
    wire["delivered_hdr10plus"] = serde_json::json!("copied");
    let replayed: StartResponse = serde_json::from_value(wire).expect("persisted response");
    assert_eq!(
        replayed.delivered_hdr10plus,
        Some(Hdr10PlusDelivered::Copied),
        "a durable replay answers what the create answered"
    );
    assert_eq!(
        serde_json::to_value(&replayed).expect("serialize")["delivered_hdr10plus"],
        serde_json::json!("copied")
    );
}

async fn assert_writer_in_band_video_init(dir: &std::path::Path) {
    let init_bytes = tokio::fs::read(dir.join("init.mp4"))
        .await
        .expect("primary video init");
    let mut reader = plurx_core::fmp4::FragmentReader::new();
    reader.push(&init_bytes);
    let Some(plurx_core::fmp4::Unit::Init(init)) = reader.next_unit().expect("video init")
    else {
        panic!("expected the projected video init");
    };
    assert!(!plurx_core::fmp4::hevc_parameter_sets_complete(&init).expect("sample entry"));
    assert!(!dir.join("split-video.mp4").exists());
}

#[tokio::test]
async fn writer_native_fel_split_master_uses_its_in_band_video_init() {
    let dir = crate::test_tempdir().expect("split session directory");
    let session = uuid::Uuid::new_v4().to_string();
    let (fixture, ids) = HlsDeliveryFixture::publish_writer_native_split_actor_managed(
        dir.path(),
        &session,
        Vec::new(),
    )
    .await;
    activate_fixture_route(&fixture, &session, "native-fel-split").await;

    assert_writer_in_band_video_init(dir.path()).await;

    let master = master_playlist_response(
        State(fixture.state.clone()),
        AxPath(session.clone()),
        Query(PlaylistQuery::default()),
        HeaderMap::new(),
    )
    .await
    .expect("serve the split master from the writer's attested in-band video facts");
    assert_eq!(master.status(), StatusCode::OK);
    let master = axum::body::to_bytes(master.into_body(), 16_384)
        .await
        .expect("split master body");
    let master = std::str::from_utf8(&master).expect("UTF-8 split master");
    assert!(master.contains("CODECS=\"hev1."), "{master}");
    assert!(master.contains("SUPPLEMENTAL-CODECS=\"dvhe.08.06/db1p\""), "{master}");
    assert!(master.contains("VIDEO-RANGE=PQ,AUDIO=\"audio\""), "{master}");
    assert!(master.contains(&format!("video/{}/index.m3u8", ids.video)));
    assert!(master.contains(&format!("audio/{}/index.m3u8", ids.audio)));
}

#[tokio::test]
async fn prepared_writer_fel_split_keeps_saved_subtitle_identity_on_local_and_relay_reads() {
    fn wire_request(session: &str, resource: RelayResource, deadline: Instant) -> RelayRequest {
        let sent = RelayRequest {
            session_id: session.to_owned(),
            resource,
            deadline_unix_ms: resource_deadline_unix_ms(deadline)
                .expect("unexpired public request deadline"),
            headers: RelayHeaders::default(),
        };
        let bytes = serde_json::to_vec(&sent).expect("serialize ingress request");
        let received: RelayRequest =
            serde_json::from_slice(&bytes).expect("decode owner request");
        assert!(received.is_valid());
        received
    }

    async fn read_child(
        fixture: &HlsDeliveryFixture,
        session: &str,
        slot: i64,
        name: &str,
    ) -> axum::body::Bytes {
        let local = subtitle_vtt(
            State(fixture.state.clone()),
            AxPath((session.to_owned(), slot, name.to_owned())),
            HeaderMap::new(),
        )
        .await
        .expect("prepared subtitle child");
        let relay = relay_from_wire_for_test(
            &fixture.state,
            wire_request(
                session,
                RelayResource::SubtitleSegment {
                    index: slot,
                    segment: name.to_owned(),
                },
                if name == "prepared.m3u8" {
                    playlist_request_deadlines(&fixture.state).1
                } else {
                    response_publication_deadline()
                },
            ),
        )
        .await;
        assert_eq!(local.status(), StatusCode::OK, "{name}");
        assert_eq!(relay.status(), StatusCode::OK, "{name}");
        let bytes = axum::body::to_bytes(local.into_body(), 16_384)
            .await
            .expect("body of the local prepared subtitle child");
        assert_eq!(
            axum::body::to_bytes(relay.into_body(), 16_384)
                .await
                .expect("body of the relayed prepared subtitle child"),
            bytes,
            "{name}"
        );
        bytes
    }

    let mut saved = file_with_stored_ai_rendition()
        .downloaded_subtitles
        .remove(0);
    saved.vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nSelected translation\n".into();
    let mut other = saved.clone();
    other.text_translation = None;
    other.provider_file_id = 729;
    other.vtt = saved
        .vtt
        .replace("Selected translation", "Different provider caption");
    other.hearing_impaired = true;

    for missing in [false, true] {
        let dir = crate::test_tempdir().expect("split session directory");
        let session = uuid::Uuid::new_v4().to_string();
        let (fixture, ids) = HlsDeliveryFixture::publish_writer_native_split_actor_managed(
            dir.path(),
            &session,
            vec![other.clone(), saved.clone()],
        )
        .await;

        assert_writer_in_band_video_init(dir.path()).await;
        // Only the saved translation was advertised before the same-language
        // provider track took its old slot on the writer's new attachment.
        let mut predecessor = staging_source(&fixture).await;
        assert_eq!(
            predecessor.downloaded_subtitles.remove(0).stable_id(),
            other.stable_id()
        );
        predecessor.subtitle_streams.remove(0);
        predecessor.subtitle_streams[0].index = 0;
        let selected = &mut predecessor.downloaded_subtitles[0];
        assert_eq!(selected.stable_id(), saved.stable_id());
        if missing {
            selected
                .text_translation
                .as_mut()
                .expect("translation metadata for the selected track")
                .artifact_key = "f".repeat(64);
        }
        let catalog = PreparedSubtitleCatalog::capture(&predecessor).expect("captured track");
        let response = serde_json::json!({
            (PREPARED_PLAYLIST_SHAPE_FIELD): PREPARED_SUBTITLE_SHAPE,
            (PREPARED_SUBTITLE_CATALOG_FIELD): catalog,
        });
        activate_fixture_route_with_response(
            &fixture,
            &session,
            "prepared-native-fel-split",
            response.to_string(),
        )
        .await;

        let (context, media_file, owner) = session_file(
            &fixture.state,
            &session,
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .expect("writer presentation");
        assert!(!owner.allows_rolling_scalar());
        let native = Some(crate::media_sessions::PREPARED_VOD_NATIVE_MODE);
        let acquisition_start_ms = Some(1_125);
        let local = playlist(
            State(fixture.state.clone()),
            AxPath(session.clone()),
            Query(PlaylistQuery {
                native,
                acquisition_start_ms,
                ..Default::default()
            }),
            HeaderMap::new(),
        )
        .await;
        let relay = relay_from_wire_for_test(
            &fixture.state,
            wire_request(
                &session,
                RelayResource::Playlist {
                    native,
                    subtitle: None,
                    acquisition_start_ms,
                }
                .for_acquisition_peer(true),
                playlist_request_deadlines(&fixture.state).1,
            ),
        )
        .await;
        let (relay_head, relay_body) = relay.into_parts();
        if missing {
            assert!(
                matches!(local, Err(ApiError::Internal(reason)) if reason == "prepared subtitle catalog changed")
            );
            assert_eq!(relay_head.status, StatusCode::INTERNAL_SERVER_ERROR);
            continue;
        }

        let (local_head, local_body) = local.expect("prepared split master").into_parts();
        assert_eq!(local_head.status, StatusCode::OK);
        assert_eq!(relay_head.status, StatusCode::OK);
        let bytes = axum::body::to_bytes(local_body, 16_384)
            .await
            .expect("body of the local prepared split master");
        assert_eq!(
            axum::body::to_bytes(relay_body, 16_384)
                .await
                .expect("body of the relayed prepared split master"),
            bytes
        );
        let master = std::str::from_utf8(&bytes).expect("UTF-8 prepared split master");
        let facts = ids
            .video_facts
            .as_ref()
            .expect("writer-attested video sample entry");
        assert!(facts.codec.starts_with("hev1."), "{facts:?}");
        let fallback_bps = media_file.bitrate.unwrap_or(25_000_000).max(128_000) as u64;
        let (peak, average) = context
            .bandwidth
            .map_or((fallback_bps, fallback_bps), |budget| {
                (budget.peak_bps, budget.average_bps)
            });
        let frame_rate = context
            .frame_rate
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .map_or_else(String::new, |rate| format!(",FRAME-RATE={rate:.3}"));
        let variant = format!(
            "#EXT-X-STREAM-INF:BANDWIDTH={peak},AVERAGE-BANDWIDTH={average},RESOLUTION={}x{}{frame_rate},\
             CODECS=\"{},{}\",SUPPLEMENTAL-CODECS=\"dvhe.08.06/db1p\",VIDEO-RANGE=PQ,AUDIO=\"audio\",SUBTITLES=\"subs\"",
            facts.width, facts.height, facts.codec, ids.audio_codec
        );
        let mut lines = master
            .lines()
            .filter(|line| line.starts_with("#EXT-X-STREAM-INF:"));
        assert_eq!(lines.next(), Some(variant.as_str()), "{master}");
        assert!(lines.next().is_none(), "{master}");
        assert!(master.contains(&format!("{variant}\nvideo/{}/index.m3u8\n", ids.video)));
        assert!(master.contains(&format!("URI=\"audio/{}/index.m3u8\"", ids.audio)));

        let expected = format!(
            "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"English · English\",LANGUAGE=\"en\",\
             DEFAULT=NO,AUTOSELECT=YES,FORCED=NO,URI=\"subs/0/prepared.m3u8?track_id={}\"",
            saved.stable_id()
        );
        let mut subtitles = master
            .lines()
            .filter(|line| line.starts_with("#EXT-X-MEDIA:TYPE=SUBTITLES,"));
        let rendition = subtitles.next().expect("frozen saved subtitle rendition");
        assert_eq!(rendition, expected);
        assert!(
            subtitles.next().is_none(),
            "the same-language provider track was never selected"
        );
        let uri = rendition
            .split_once("URI=\"")
            .expect("URI attribute on the saved subtitle rendition")
            .1
            .trim_end_matches('"');
        let path = uri
            .split_once('?')
            .expect("track identity query on the saved subtitle URI")
            .0
            .strip_prefix("subs/")
            .expect("subtitle catalog path under subs/");
        let (slot, playlist_name) = path
            .split_once('/')
            .expect("subtitle catalog slot and playlist name");
        let slot = slot.parse::<i64>().expect("numeric subtitle catalog slot");
        let playlist = read_child(&fixture, &session, slot, playlist_name).await;
        let segment = std::str::from_utf8(&playlist)
            .expect("UTF-8 prepared subtitle playlist")
            .lines()
            .find(|line| !line.is_empty() && !line.starts_with('#'))
            .expect("the writer's first prepared subtitle segment");
        assert_eq!(segment, "prepared-seg00000.vtt");
        let vtt = read_child(&fixture, &session, slot, segment).await;
        assert_eq!(
            vtt.as_ref(),
            b"WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:0,LOCAL:00:00:00.000\n\n\
                                  00:00:00.000 --> 00:00:01.000\nSelected translation\n\n"
        );
    }
}
