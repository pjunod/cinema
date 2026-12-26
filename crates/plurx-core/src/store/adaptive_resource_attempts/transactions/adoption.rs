//! Adaptive activation branch: no second ordinary activation after commit.
use super::*;

/// Private validated plan, never a deserializable activation capability.
pub(crate) struct AdoptionPlan {
    pub(crate) input: AdaptiveAdoption,
    statements: Statements,
}

pub(super) fn route_json(alias: &str) -> String {
    let fields = [
        "incarnation_id",
        "session_id",
        "playback_id",
        "recovery_epoch",
        "request_fingerprint",
        "owner_node_id",
        "owner_epoch",
        "lease_expires_at_ms",
        "state",
        "terminal_reason",
        "publication_ready_at_ms",
        "recipe_json",
        "response_json",
        "produced_playable_through_ms",
        "fetched_through_ms",
        "media_origin_ms",
        "media_sequence",
        "discontinuity_sequence",
        "updated_at_ms",
        "drain_deadline_ms",
    ];
    let mut entries = fields
        .iter()
        .map(|field| format!("'{field}',{alias}.{field}"))
        .collect::<Vec<_>>();
    entries.push(format!(
        "'principal',json_object('kind','local','user_id',{alias}.user_id)"
    ));
    format!("json_object({})", entries.join(","))
}

async fn outcome<B: Backend>(
    store: &B,
    input: &AdaptiveAdoption,
) -> Result<MediaSessionActivationOutcome, StoreError> {
    let layout = store.attempt_layout().await?;
    let predecessor = input
        .binding
        .expected_predecessor_incarnation_id
        .map_or_else(|| "NULL".into(), |id| quote(&id.to_string()));
    let rows=store.attempt_read(format!("SELECT CASE WHEN ({}) THEN json_object('route',json({}),'predecessor',json((SELECT {} FROM media_sessions p WHERE p.incarnation_id={predecessor} AND p.user_id={} AND p.playback_id={}))) ELSE 'unavailable' END AS payload FROM media_sessions s WHERE s.incarnation_id={}",schema::ready_guard_for(layout, store.attempt_outage_fence()),route_json("s"),route_json("p"),input.binding.principal.local_user_id().ok_or_else(invalid)?,quote(&input.binding.playback_id),quote(&input.key.route_incarnation_id.to_string()))).await?;
    let [row] = rows.as_slice() else {
        return Err(invalid());
    };
    let value: serde_json::Value = serde_json::from_str(row).map_err(|_| invalid())?;
    let route: crate::domain::MediaSessionRoute =
        serde_json::from_value(value.get("route").cloned().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
    let predecessor: Option<crate::domain::MediaSessionRoute> =
        serde_json::from_value(value.get("predecessor").cloned().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
    let activation = &input.activation;
    if route.incarnation_id != input.key.route_incarnation_id.to_string()
        || route.session_id != input.key.session_id.to_string()
        || route.owner_epoch != input.key.owner_epoch
        || route.owner_node_id != input.key.worker_node_id
        || route.principal != input.binding.principal
        || route.playback_id != input.binding.playback_id
        || route.request_fingerprint != input.binding.request_fingerprint
        || route.recovery_epoch != input.binding.recovery_epoch.to_string()
        || route.recipe_json != activation.recipe_json
        || route.response_json != activation.response_json
        || route.media_origin_ms != activation.media_origin_ms
    {
        return Err(invalid());
    }
    Ok(MediaSessionActivationOutcome { route, predecessor })
}

/// Called from activate_with_authority's private typed adaptive branch.
pub(crate) async fn commit_adoption<B: Backend>(
    store: &B,
    plan: &AdoptionPlan,
) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
    store.attempt_transaction(plan.statements.clone()).await?;
    Ok(Some(outcome(store, &plan.input).await?))
}

/// The retained Adopt DTO's own activation shape. It never reads the clock,
/// so the original worker's later publication checks the SAME bytes.
fn exact_activation(input: &AdaptiveAdoption) -> Result<bool, StoreError> {
    let binding = &input.binding;
    let key = &input.key;
    let activation = &input.activation;
    Ok(
        !(activation.incarnation_id != key.route_incarnation_id.to_string()
            || activation.session_id != key.session_id.to_string()
            || activation.principal != binding.principal
            || activation.playback_id != binding.playback_id
            || activation.recovery_epoch != binding.recovery_epoch.to_string()
            || activation.request_id.as_deref() != Some(binding.key.request_id.as_str())
            || activation.request_fingerprint != binding.request_fingerprint
            || activation.owner_node_id != key.worker_node_id
            || !activation.fence_predecessor
            || activation.expected_predecessor_incarnation_id
                != binding
                    .expected_predecessor_incarnation_id
                    .map(|id| id.to_string())
            || activation.expected_desired_revision != binding.expected_desired_revision
            || activation.publication_ready_at_ms
                != crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED
            || activation.now_ms != input.context.now_ms
            || activation.lease_expires_at_ms <= activation.now_ms
            || activation.recipe_json.len() > 32 * 1024
            || selected_recipe_digest(&activation.recipe_json)?
                != input.worker.selected_recipe_digest
            || activation.response_json.len() > 64 * 1024
            || serde_json::from_str::<serde_json::Value>(&activation.recipe_json).is_err()
            || serde_json::from_str::<serde_json::Value>(&activation.response_json).is_err()),
    )
}

pub(super) async fn check_open_winner<B: Backend>(
    store: &B,
    operation: &Operation<'_>,
    worker: &WorkerBinding,
) -> Result<Option<AttemptRefusal>, StoreError> {
    let binding = operation.binding;
    let key = operation.key;
    let Some(current) = status(store, &binding.key, &binding.principal).await? else {
        return Ok(Some(AttemptRefusal::StaleBinding));
    };
    if current.binding != *binding {
        return Ok(Some(AttemptRefusal::Conflict));
    }
    if current.winner_attempt_id != Some(key.attempt_id)
        || current.disposition != RequestDisposition::Open
    {
        return Ok(Some(AttemptRefusal::WinnerLost));
    }
    if current.sequence != operation.context.expected_request_sequence
        || !current.attempts.iter().any(|a| {
            a.key == *key
                && a.sequence == operation.context.expected_attempt_sequence
                && a.phase == AttemptPhase::Winner
                && a.worker.as_ref() == Some(worker)
        })
    {
        return Ok(Some(AttemptRefusal::StaleBinding));
    }
    if operation.context.now_ms >= worker.prepared_expires_at_ms {
        return Ok(Some(AttemptRefusal::Expired));
    }
    Ok(None)
}

pub(super) fn open_winner_assertion(
    operation: &Operation<'_>,
    worker: &WorkerBinding,
) -> Result<String, StoreError> {
    let attempt = quote(&operation.key.attempt_id.to_string());
    Ok(schema::assertion(&format!(
        "({}) AND ({}) AND EXISTS(SELECT 1 FROM media_resource_requests r WHERE {}
         AND r.disposition='open' AND r.winner_attempt_id={attempt})
         AND EXISTS(SELECT 1 FROM media_resource_attempts WHERE attempt_id={attempt}
         AND phase='winner' AND worker_json={})",
        exact_request(operation)?,
        exact_attempt(operation)?,
        request_predicate(operation.binding, "r"),
        quote(&encode(worker)?)
    )))
}

pub(crate) async fn adopt<B: Backend>(
    store: &B,
    input: &AdaptiveAdoption,
) -> Result<AttemptAdoption, StoreError> {
    input.worker.validate(&input.binding, &input.key)?;
    let operation = Operation {
        context: &input.context,
        binding: &input.binding,
        key: &input.key,
        action: "adopt",
        payload: payload("adopt", input)?,
    };
    if let Some(result) = admit(store, &operation).await? {
        return match result {
            AttemptMutation::Replay(_) => Ok(AttemptAdoption::Replay(outcome(store, input).await?)),
            AttemptMutation::Refused(reason) => Ok(AttemptAdoption::Refused(reason)),
            AttemptMutation::Applied(_) => Err(invalid()),
        };
    }
    if !exact_activation(input)? {
        return Ok(AttemptAdoption::Refused(AttemptRefusal::Conflict));
    }
    let binding = &input.binding;
    let key = &input.key;
    let activation = &input.activation;
    if let Some(reason) = check_open_winner(store, &operation, &input.worker).await? {
        return Ok(AttemptAdoption::Refused(reason));
    }
    let layout = store.attempt_layout().await?;
    let user = binding.principal.local_user_id().ok_or_else(invalid)?;
    let mut statements = operation.open(layout, store.attempt_outage_fence())?;
    statements.push(open_winner_assertion(&operation, &input.worker)?);
    let pointer_owner = layout.owner("pointer");
    let predecessor = binding
        .expected_predecessor_incarnation_id
        .map_or_else(|| "NULL".into(), |id| quote(&id.to_string()));
    let pointer=format!("(SELECT current_incarnation_id FROM media_playback_pointers pointer WHERE {pointer_owner}={} AND pointer.playback_id={})",quote(&binding.principal.owner_key()),quote(&binding.playback_id));
    statements.extend(playback_context(binding, layout));
    // Preserve the ordinary activation's special ingress authorities. Frozen
    // channel recipes belong to the ORIGINAL root incarnation, not a guessed
    // worker route. A selected recipe must be exactly that admitted recipe.
    let recipe = quote(&activation.recipe_json);
    let library_owner = layout.owner("channel");
    statements.push(schema::assertion(&format!("coalesce(json_type({recipe},'$.library_channel'),'null')='null' OR EXISTS(SELECT 1 FROM library_channel_session_recipes channel WHERE {library_owner}={} AND channel.request_id={} AND channel.incarnation_id={} AND channel.recipe_json={recipe})",quote(&binding.principal.owner_key()),quote(&binding.key.request_id),quote(&binding.key.request_incarnation_id.to_string()))));
    if let Some(play_id) = binding.key.request_id.strip_prefix("jellyfin:") {
        statements.push(schema::assertion(&format!("EXISTS(SELECT 1 FROM jellyfin_plays WHERE play_id={} AND user_id={user} AND playback_id={} AND ((state='pending' AND expires_at_ms>{}) OR (state='active' AND native_incarnation_id={})) AND json_extract(payload,'$.native_request_fingerprint')={} AND json_extract(payload,'$.source_origin_ms')={} AND EXISTS(SELECT 1 FROM jellyfin_login_tokens l JOIN tokens t ON t.token_hash=l.token_hash AND t.user_id=l.user_id WHERE l.token_hash=jellyfin_plays.token_digest AND l.user_id=jellyfin_plays.user_id AND l.device_digest=jellyfin_plays.device_digest AND l.client_family=jellyfin_plays.client_family) AND EXISTS(SELECT 1 FROM jellyfin_entity_ids WHERE wire_id=jellyfin_plays.item_wire_id AND retired=0) AND EXISTS(SELECT 1 FROM jellyfin_entity_ids WHERE wire_id=jellyfin_plays.file_wire_id AND retired=0) AND lower(trim(coalesce((SELECT value FROM settings WHERE key='compat.jellyfin.enabled'),''),char(9)||char(10)||char(11)||char(12)||char(13)||' ')) IN('1','true','yes','on') AND (SELECT value FROM settings WHERE key='compat.jellyfin.generation')=json_extract(jellyfin_plays.payload,'$.switch_generation'))",quote(play_id),quote(&binding.playback_id),input.context.now_ms,quote(&key.route_incarnation_id.to_string()),quote(&binding.request_fingerprint),activation.media_origin_ms)));
    }
    let root_owner = layout.owner("root");
    statements.push(schema::assertion(&format!("EXISTS(SELECT 1 FROM media_session_requests root WHERE {root_owner}={} AND root.request_id={} AND root.incarnation_id={} AND root.request_fingerprint={} AND root.playback_id={} AND root.state='starting' AND root.claim_expires_at_ms={} AND root.claim_expires_at_ms>{} AND EXISTS(SELECT 1 FROM users WHERE id={user}))",quote(&binding.principal.owner_key()),quote(&binding.key.request_id),quote(&binding.key.request_incarnation_id.to_string()),quote(&binding.request_fingerprint),quote(&binding.playback_id),binding.original_deadline_ms,input.context.now_ms)));
    statements.push(schema::assertion(&format!("EXISTS(SELECT 1 FROM media_sessions s JOIN job_leases l ON l.resource='session:'||s.incarnation_id WHERE s.incarnation_id={} AND s.session_id={} AND s.user_id={user} AND s.playback_id={} AND s.request_fingerprint={} AND s.recovery_epoch={} AND s.owner_node_id={} AND s.owner_epoch={} AND s.state='starting' AND s.publication_ready_at_ms={} AND l.owner_node_id=s.owner_node_id AND l.fence=s.owner_epoch AND l.expires_at_ms>{} AND l.revision<9223372036854775807)",quote(&key.route_incarnation_id.to_string()),quote(&key.session_id.to_string()),quote(&binding.playback_id),quote(&binding.request_fingerprint),quote(&binding.recovery_epoch.to_string()),quote(&key.worker_node_id),key.owner_epoch,crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,input.context.now_ms)));
    statements.push(format!("UPDATE job_leases SET expires_at_ms={},revision=revision+1,updated_at_ms={} WHERE resource={} AND owner_node_id={} AND fence={}",activation.lease_expires_at_ms,input.context.now_ms,quote(&format!("session:{}",key.route_incarnation_id)),quote(&key.worker_node_id),key.owner_epoch));
    statements.push_bound(
        "UPDATE media_sessions SET state='active',recipe_json=$1,response_json=$2,media_origin_ms=$3,lease_expires_at_ms=$4,updated_at_ms=$5 WHERE incarnation_id=$6 AND state='starting'",
        vec![
            activation.recipe_json.clone().into(),
            activation.response_json.clone().into(),
            activation.media_origin_ms.into(),
            activation.lease_expires_at_ms.into(),
            input.context.now_ms.into(),
            key.route_incarnation_id.into(),
        ],
    )?;
    if let Some(id) = binding.expected_predecessor_incarnation_id {
        statements.push_bound(
            "UPDATE media_sessions SET state='ended',terminal_reason='superseded',lease_expires_at_ms=$1,publication_ready_at_ms=$2,updated_at_ms=$1 WHERE incarnation_id=$3 AND user_id=$4 AND playback_id=$5 AND state!='ended'",
            vec![
                input.context.now_ms.into(),
                crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED.into(),
                id.into(),
                user.into(),
                binding.playback_id.clone().into(),
            ],
        )?;
    }
    statements.push(format!("DELETE FROM cache_consumer_pins WHERE consumer_kind='media_session' AND consumer_id={predecessor}"));
    statements.push(format!("UPDATE job_leases SET expires_at_ms=min(expires_at_ms,{}),revision=revision+1,updated_at_ms={} WHERE resource='session:'||{predecessor} AND revision<9223372036854775807 AND EXISTS(SELECT 1 FROM media_sessions s WHERE s.incarnation_id={predecessor} AND s.owner_node_id=job_leases.owner_node_id AND s.owner_epoch=job_leases.fence)",input.context.now_ms,input.context.now_ms));
    let (column, columns, values) = if layout == Layout::Principal {
        (
            "owner_key",
            ",owner_key,principal_kind,share_grant_id,share_viewer_key",
            format!(
                ",{},'local',NULL,NULL",
                quote(&binding.principal.owner_key())
            ),
        )
    } else {
        ("user_id", "", String::new())
    };
    let desired_owner = layout.owner("desired");
    statements.push(format!("INSERT INTO media_playback_pointers(user_id,playback_id,current_incarnation_id,updated_at_ms,desired_revision{columns}) VALUES({user},{},{},{},(SELECT revision FROM media_playback_desired desired WHERE {desired_owner}={} AND playback_id={}){values}) ON CONFLICT({column},playback_id) DO UPDATE SET current_incarnation_id=excluded.current_incarnation_id,updated_at_ms=excluded.updated_at_ms,desired_revision=excluded.desired_revision",quote(&binding.playback_id),quote(&key.route_incarnation_id.to_string()),input.context.now_ms,quote(&binding.principal.owner_key()),quote(&binding.playback_id)));
    if binding.key.request_id.starts_with("jellyfin:") {
        let expires = input
            .context
            .now_ms
            .checked_add(crate::store::jellyfin_play::JELLYFIN_TERMINAL_PLAY_TTL_MS)
            .ok_or_else(invalid)?;
        let request = quote(&binding.key.request_id);
        statements.push(format!("UPDATE jellyfin_plays SET state='ended',expires_at_ms={expires},payload=json_set(payload,'$.superseded_by',substr({request},10)) WHERE user_id={user} AND playback_id={} AND state IN('pending','active') AND play_id!=substr({request},10) AND EXISTS(SELECT 1 FROM media_playback_pointers p JOIN media_sessions m ON m.incarnation_id=p.current_incarnation_id WHERE p.user_id={user} AND p.playback_id={} AND p.current_incarnation_id={} AND m.state='active' AND EXISTS(SELECT 1 FROM jellyfin_plays chosen WHERE chosen.play_id=substr({request},10) AND chosen.user_id={user} AND chosen.playback_id={} AND chosen.state='pending' AND json_extract(chosen.payload,'$.native_request_fingerprint')=m.request_fingerprint AND (jellyfin_plays.state='active' OR coalesce(json_extract(jellyfin_plays.payload,'$.negotiation_order'),0)<coalesce(json_extract(chosen.payload,'$.negotiation_order'),0))))",quote(&binding.playback_id),quote(&binding.playback_id),quote(&key.route_incarnation_id.to_string()),quote(&binding.playback_id)));
    }
    statements.push(format!("UPDATE media_session_requests AS root SET incarnation_id={},owner_node_id={},state='resolved',response_json={},updated_at_ms={} WHERE {root_owner}={} AND request_id={}",quote(&key.route_incarnation_id.to_string()),quote(&key.worker_node_id),quote(&activation.response_json),input.context.now_ms,quote(&binding.principal.owner_key()),quote(&binding.key.request_id)));
    statements.push(advance_request(&operation, ",disposition='adopted'"));
    statements.push(advance_attempt(&operation, ""));
    statements.push(schema::assertion(&format!("EXISTS(SELECT 1 FROM job_leases WHERE resource={} AND owner_node_id={} AND fence={} AND expires_at_ms={} AND updated_at_ms={}) AND EXISTS(SELECT 1 FROM media_session_requests root WHERE {root_owner}={} AND root.request_id={} AND root.incarnation_id={} AND root.owner_node_id={} AND root.state='resolved' AND root.response_json={})",quote(&format!("session:{}",key.route_incarnation_id)),quote(&key.worker_node_id),key.owner_epoch,activation.lease_expires_at_ms,input.context.now_ms,quote(&binding.principal.owner_key()),quote(&binding.key.request_id),quote(&key.route_incarnation_id.to_string()),quote(&key.worker_node_id),quote(&activation.response_json))));
    if binding.expected_predecessor_incarnation_id.is_some() {
        statements.push(schema::assertion(&format!("EXISTS(SELECT 1 FROM media_sessions WHERE incarnation_id={predecessor} AND state='ended' AND terminal_reason='superseded' AND publication_ready_at_ms={}) AND NOT EXISTS(SELECT 1 FROM cache_consumer_pins WHERE consumer_kind='media_session' AND consumer_id={predecessor}) AND NOT EXISTS(SELECT 1 FROM job_leases WHERE resource='session:'||{predecessor} AND expires_at_ms>{})",crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,input.context.now_ms)));
    }
    statements.push(schema::assertion(&format!("{pointer}={} AND EXISTS(SELECT 1 FROM media_sessions WHERE incarnation_id={} AND state='active' AND owner_epoch={} AND publication_ready_at_ms={})",quote(&key.route_incarnation_id.to_string()),quote(&key.route_incarnation_id.to_string()),key.owner_epoch,crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED)));
    operation.finish(&mut statements)?;
    let plan = AdoptionPlan {
        input: input.clone(),
        statements,
    };
    let outcome = store.attempt_activate(&plan).await?.ok_or_else(invalid)?;
    Ok(AttemptAdoption::Applied(outcome))
}

/// The original worker's exact publication of its own committed Adopt, once
/// it has attached the Rendition under its serving admission: the adaptive
/// analog of the ordinary owner's Confirm (every activation begins BLOCKED;
/// only an owner that observes the exact commit while retaining serving
/// authority clears it). Adopt itself never commits 0, so a late Adopt or a
/// failed attach stays unpublishable. Only the route's BLOCKED -> 0 column
/// moves: no second owner and no ledger phase. A replay of an already
/// published route changes no row and still passes; an ended, expired or
/// re-pointed route fails the assertion and surfaces as a database error.
pub(crate) async fn publish<B: Backend>(
    store: &B,
    input: &AdaptiveAdoption,
    now_ms: i64,
) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
    input.context.validate()?;
    input.key.validate(&input.binding)?;
    input.worker.validate(&input.binding, &input.key)?;
    let Some(user) = input.binding.principal.local_user_id().filter(|id| *id > 0) else {
        return Ok(None);
    };
    if now_ms <= 0 || !exact_activation(input)? {
        return Ok(None);
    }
    let binding = &input.binding;
    let (attempt_ready, trial_domain_ready) = readiness_with_trial_domain(store, true).await?;
    if attempt_ready != AttemptSchemaReadiness::Ready {
        return Ok(None);
    }
    let key = &input.key;
    let activation = &input.activation;
    let layout = store.attempt_layout().await?;
    let mut values: Vec<Value> = Vec::new();
    let mut bind = |value: Value| {
        values.push(value);
        format!("${}", values.len())
    };
    let owner = bind(binding.principal.owner_key().into());
    let playback = bind(binding.playback_id.clone().into());
    let route = bind(key.route_incarnation_id.into());
    let worker = bind(key.worker_node_id.clone().into());
    let attempt = bind(key.attempt_id.into());
    let response = bind(activation.response_json.clone().into());
    let epoch = bind(key.owner_epoch.into());
    let now = bind(now_ms.into());
    let user = bind(user.into());
    let request = bind(binding.key.request_id.clone().into());
    let request_incarnation = bind(binding.key.request_incarnation_id.into());
    let binding_json = bind(encode(binding)?.into());
    let key_json = bind(encode(key)?.into());
    let worker_json = bind(encode(&input.worker)?.into());
    let lease = bind(format!("session:{}", key.route_incarnation_id).into());
    let session = bind(key.session_id.into());
    let fingerprint = bind(binding.request_fingerprint.clone().into());
    let recovery = bind(binding.recovery_epoch.to_string().into());
    let recipe = bind(activation.recipe_json.clone().into());
    let origin = bind(activation.media_origin_ms.into());
    let pointer_owner = layout.owner("pointer");
    let root_owner = layout.owner("root");
    // The committed Adopt's custody, re-asserted for a replay as well.
    let custody=format!("EXISTS(SELECT 1 FROM media_playback_pointers pointer WHERE {pointer_owner}={owner} AND pointer.playback_id={playback} AND pointer.current_incarnation_id={route}) AND EXISTS(SELECT 1 FROM media_session_requests root WHERE {root_owner}={owner} AND root.request_id={request} AND root.incarnation_id={route} AND root.owner_node_id={worker} AND root.state='resolved' AND root.response_json={response}) AND EXISTS(SELECT 1 FROM media_resource_requests r WHERE r.owner_key={owner} AND r.request_id={request} AND r.request_incarnation_id={request_incarnation} AND r.binding_json={binding_json} AND r.disposition='adopted' AND r.winner_attempt_id={attempt}) AND EXISTS(SELECT 1 FROM media_resource_attempts a WHERE a.attempt_id={attempt} AND a.key_json={key_json} AND a.worker_json={worker_json}) AND EXISTS(SELECT 1 FROM job_leases l WHERE l.resource={lease} AND l.owner_node_id={worker} AND l.fence={epoch} AND l.expires_at_ms>{now})");
    let exact=format!("incarnation_id={route} AND session_id={session} AND user_id={user} AND playback_id={playback} AND request_fingerprint={fingerprint} AND recovery_epoch={recovery} AND owner_node_id={worker} AND owner_epoch={epoch} AND state='active' AND recipe_json={recipe} AND response_json={response} AND media_origin_ms={origin} AND lease_expires_at_ms>{now} AND lease_expires_at_ms=(SELECT expires_at_ms FROM job_leases WHERE resource={lease} AND owner_node_id={worker} AND fence={epoch})");
    let mut statements = Statements::default();
    statements.push(schema::assertion(&schema::ready_guard_for(
        layout,
        store.attempt_outage_fence(),
    )));
    // Attaching the rendition makes this exact owner renewable before
    // publication. Compare the current route/job-lease copies above, not
    // the immutable Adopt's original expiry, which renewal supersedes.
    statements.push_bound(
        &format!("UPDATE media_sessions SET publication_ready_at_ms=0,updated_at_ms={now} WHERE {exact} AND publication_ready_at_ms={} AND ({custody})",crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED),
        values.clone(),
    )?;
    statements.push_bound(
        &schema::assertion(&format!("EXISTS(SELECT 1 FROM media_sessions WHERE {exact} AND publication_ready_at_ms=0) AND ({custody})")),
        values,
    )?;
    if trial_domain_ready {
        statements.push(trial_domain::release(key));
    }
    store.attempt_transaction(statements).await?;
    let outcome = outcome(store, input).await?;
    Ok(
        (outcome.route.state == "active" && outcome.route.publication_ready_at_ms == 0)
            .then_some(outcome),
    )
}
