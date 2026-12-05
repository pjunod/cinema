"use strict";
// Closed v1 data vocabulary. No account, URL, free-form error or credential fields.
const CinemaDiagnosticWire = (() => {
  const version = 'cinema.diagnostics.v1';
  const reasons = ['connection_failed','timeout','unsupported','context_unavailable','telemetry_disabled','storage_denied','storage_full','overflow','peer_unavailable','cancelled','not_requested','interrupted','clock_unknown','revoked','history_disabled','not_delivered','node_limit'];
  // ---- generated from crates/plurx-core/tests/fixtures/diagnostics-codes-v1.json
  // by scripts/diagnostics-codes --embed; do not edit by hand ----
  const codes = ['adaptive_outage_cleanup_pending','adaptive_outage_inventory_unavailable','adaptive_trial_refused','admin_revocation_propagation_failed','ai_subtitles_admins_only','ai_subtitles_busy','airing_past','airing_unknown','already_imported','ambiguous_cursor','analysis_backlog_full','analysis_generation_conflict','analysis_prediction_stale','analysis_queue_full','analysis_source_changed','analysis_state_changed','artifact_changed','artifact_digest_mismatch','artwork_admission_limit','authorization_denied','busy','candidate_decoder_incompatible','candidate_encode_route_unavailable','candidate_identity_absent','candidate_recipe_changed','candidate_recipe_unavailable','capability_expired','captions_advertised','catalogue_changed','channel_build_busy','channel_empty','channel_limit_exceeded','channel_not_found','channel_occurrence_changed','channel_revision_changed','channel_store_unavailable','channel_unavailable','cluster_clock_grant_refused','cluster_feature_refusing','cluster_peer_directory_timed_out','cluster_peer_directory_unavailable','cluster_preflight_timed_out','cluster_recovery_authorization_unavailable','cluster_roster_stale','cluster_roster_timed_out','cluster_roster_unavailable','codec_unsupported','compatibility_start_timeout','configuration_conflict','control_rate_limited','control_unavailable','copy_clock_unknown','copy_hevc_inspection_failed','copy_init_contract_changed','copy_observation_skew','copy_output_readers_lost','copy_range_input_limit','copy_sync_unverified','copy_target_exceeded','curator_not_configured','curator_refused_key','curator_rejected','curator_too_old','curator_unreachable','decode_failed','delete_file_required','demand_conflict','device_unavailable','disabled','download_not_offered','drm_unsupported','duplicate_or_old','dvr_disabled','encoder_capacity','engine_changed','engine_unavailable','enhancement_not_applicable','epoch_conflict','epub_limit','fel_qualification_pending','foreground_preempted','global_disabled','grant_gone','graph_probe','handler_deadline','handoff_gone','handoff_scope','handoff_stale','hdr_subtitle_burn_refused','hevc_census_pending','hevc_configuration_unsupported','hevc_configuration_unverified','hls_init_invalid','hls_init_unsupported','https_body_too_large','https_invalid_json','identity_mismatch','index_probe_timeout','index_process_failed','inference_failed','inherited_show_metadata','init_inspection_unavailable','insufficient_evidence','insufficient_storage','intent_expired','invalid','invalid_attention_sequence','invalid_capabilities','invalid_control','invalid_cursor','invalid_epub','invalid_lease','invalid_quality','invalid_recipe','invalid_request','invalid_request_id','invalid_subject_request','invalid_track','invitation_consumed','item_offloaded','learner_route_ineligible','lease_conflict','live_presentation_removed','live_tv_disabled','locator_too_large','login_backoff','login_changed','maintenance_node_mismatch','maintenance_preflight_unsafe','maintenance_preparation_expired','maintenance_resume_unsafe','media_link_gone','media_owner_lost','media_owner_transition','media_session_ended','media_session_handoff_pending','media_session_overloaded','media_session_superseded','media_sessions_active','migration_remediation','model_changed','model_self_test_failed','model_unverified','native_playback_failed','network_error','no_capable_node','no_external_ids','node_maintenance','node_removal_fenced','node_removed','node_wait_capacity','not_found','not_offloadable','not_offloaded','offline_disabled','operation_stopped','output_invalid','output_too_large','owner_changed','owner_lost','owner_transition','owner_unavailable','package_corrupt','package_evicted','package_expired','package_not_ready','package_unavailable','packaged_engine_changed','packaged_engine_unqualified','path_outside_library','path_outside_roots','path_required','pause_grace_expired','permission_denied','pipeline_version_unavailable','planned_outage_cleanup_shutdown','planned_outage_operation_pending','planned_outage_owner_failed','playback_target_superseded','playlist_state_changed','prepare_queue_full','prepare_rate_limited','prepared_output_unsupported','probe_paths_with_path','probe_repair_busy','probe_repair_interrupted','probe_repair_not_eligible','processed_worker_capacity','producer_ended','producer_failed','producer_or_session_failure','profile_unavailable','provider_unconfigured','publication_changed','quality_candidate_authority_unavailable','quality_catalog_unavailable','queue_full_or_busy','queue_write_failed','quota_exceeded','recipe_excluded','refit_output_malformed','refit_rows_invalid','refit_solve_failed','reminder_limit','repair_blocked','repair_busy','repair_outcome_unknown','repair_plan_expired','repair_stale','repair_too_large','repair_wrong_node','request_conflict','request_id_reused','response_completion_capacity','response_owner_reclassification_unavailable','response_owner_transition','response_publication_timeout','response_snapshot_capacity','response_state_changed','restart_drain_active','restart_preparation_candidate_mismatch','restart_preparation_expired','restart_preparation_node_mismatch','restart_preparation_unsafe','restricted_surface','retained_artifact_unavailable','retention_limit','rolling_insufficient_capacity','rule_limit','scheduled_media_unavailable','segment_inspection_unavailable','segment_pending','segment_publication_failed','segment_too_large','segment_unavailable','segment_wait_busy','selection_superseded','server_starting','serving_fenced','session_ended','session_expired','session_failed','session_gone','settings_conflict','shared_cache_unavailable','shared_control_unsupported','sharing_art_capacity','sharing_art_invalid_response','sharing_art_not_found','sharing_art_scope_busy','sharing_art_source_busy','sharing_art_unavailable','sharing_art_variant_busy','sharing_asset_binding_refused','sharing_asset_capacity','sharing_asset_not_found','sharing_asset_unavailable','sharing_asset_unsupported','sharing_authority_unavailable','sharing_body_authority_unavailable','sharing_body_capacity','sharing_capacity','sharing_capacity_busy','sharing_caption_capacity','sharing_caption_invalid','sharing_caption_snapshot_expired','sharing_caption_unavailable','sharing_catalogue_response_unavailable','sharing_connection_authority_capacity','sharing_control_capacity','sharing_control_unavailable','sharing_credential_unavailable','sharing_cursor_expired','sharing_cursor_invalid','sharing_decision_busy','sharing_decision_capacity','sharing_decision_projection_failed','sharing_decision_shape_mismatch','sharing_decision_unavailable','sharing_delivery_capacity','sharing_delivery_forbidden','sharing_delivery_session_required','sharing_delivery_unavailable','sharing_details_capacity','sharing_disabled','sharing_endpoints_unavailable','sharing_expired','sharing_generation_conflict','sharing_history_authority_unavailable','sharing_history_library_changed','sharing_history_unavailable','sharing_import_inactive','sharing_invalid_request','sharing_member_floor_unavailable','sharing_metadata_capacity','sharing_not_found','sharing_pairing_code_mismatch','sharing_peer_auth_failed','sharing_pin_confirmation_required','sharing_playback_authority_unavailable','sharing_playback_response_unavailable','sharing_progress_conflict','sharing_progress_session_binding_unavailable','sharing_progress_stale','sharing_protocol_unsupported','sharing_query_changed','sharing_receiver_forward_unresolved','sharing_receiver_presentation_unavailable','sharing_resource_busy','sharing_resource_unsupported','sharing_revision_key_unavailable','sharing_rotation_not_found','sharing_self_import','sharing_source_not_prepared','sharing_source_unavailable','sharing_start_capacity','sharing_start_conflict','sharing_start_deadline','sharing_start_relocate_unassigned','sharing_start_unavailable','sharing_start_unresolved','sharing_start_unsupported','sharing_transport_authority_unavailable','sharing_watch_unsupported','slice_publication_refused','source_attestation_failed','source_attestation_timeout','source_catalog_read_failed','source_catalog_write_failed','source_changed','source_clock_unsupported','source_custody_unavailable','source_declaration_unsupported','source_format_changed','source_language_unsupported','source_pass_timeout','source_probe_timeout','source_process_failed','source_read_cleanup_pending','source_read_failed','source_record_failed','source_rescan_required','source_unavailable','source_verifying','spoken_language_unknown','stale_context','stale_control','stale_generation','stale_target','startup_timeout','state_conflict','stream_failed','subject_cursor_restart','subject_job_limit','subject_preview_gone','subject_unavailable','subtitle_changed','subtitle_invalid','subtitle_not_text','subtitle_provider_credentials','subtitle_provider_disabled','subtitle_provider_quota','subtitle_provider_unavailable','subtitle_too_large','subtitle_unavailable','support_bundle_failed','tag_in_use','title_analysis_settled','track_changed','transcode_capacity_pending','translation_snapshot_expired','translation_unverified','transport_unavailable','tuner_capacity','tuner_unavailable','unauthorized','unavailable','unsafe_shutdown','unsupported_build','unsupported_epub','unsupported_hevc_delivery','unsupported_media','unsupported_progressive_delivery','vod_audio_recipe_invalid','vod_audio_track_missing','vod_continuous_audio_invalid','vod_continuous_recipe_invalid','vod_decoder_plan_refused','vod_disabled','vod_dv_planning_invalid','vod_engine_unattested','vod_family_capacity','vod_family_catalog_missing','vod_family_invalid','vod_frame_cadence_unknown','vod_head_regeneration_busy','vod_head_regeneration_oversize','vod_index_pending','vod_invalid_height','vod_output_budget_refused','vod_passive_policy_invalid','vod_passive_route_expired','vod_preparation_changed','vod_processed_contract_invalid','vod_recipe_unresolved','vod_reopen_required','vod_resurrection_unavailable','vod_session_ended','vod_session_released','vod_source_head_pending','vod_source_rescan_required','vod_source_unsupported','vod_subtitle_burn_unavailable','vod_subtitle_track_missing','vod_subtitle_undeliverable','vod_transcode_unavailable','vod_video_geometry_unknown','waiting_for_playback_capacity','watch_conflicts_unaccepted','worker_changed','worker_interrupted','worker_source_unavailable'];
  const reservedCodes = ['unlisted','untyped'];
  // ---- end generated codes ----
  // The server's typed refusal, as a fact: listed codes verbatim, a typed code
  // this build does not list as `unlisted`, no typed code as `untyped`.
  const code = value => typeof value === 'string' && value ? (codes.includes(value) ? value : 'unlisted') : 'untyped';
  const names = ['summary.txt','description.txt','client-events.jsonl','playback.json','connection.json','server-events.jsonl','server-snapshot.json','diagnostics/platform.json'];
  const wireAssert = ok => { if (!ok) throw new Error('Invalid diagnostic data'); };
  const keys = (o, required, optional=[]) => { wireAssert(o && typeof o === 'object' && !Array.isArray(o)); wireAssert(required.every(k => Object.hasOwn(o,k))); wireAssert(Object.keys(o).every(k => required.includes(k)||optional.includes(k))); };
  const one = (v, values) => wireAssert(typeof v === 'string' && values.includes(v));
  const integer = (n,max) => wireAssert(typeof n === 'number' && Number.isSafeInteger(n) && n >= 0 && !Object.is(n,-0) && n <= max);
  const decimal = s => typeof s === 'string' && /^(0|[1-9][0-9]{0,19})$/.test(s) && (s.length < 20 || s <= '18446744073709551615');
  const uuid = s => typeof s === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(s);
  function strict(text,limit=65536) {
    wireAssert(typeof text === 'string' && new TextEncoder().encode(text).length <= limit);
    let stack=[], i=0;
    while(i<text.length) {
      const ch=text[i];
      if(ch==='{'||ch==='[') { wireAssert(stack.length<17); stack.push(ch==='{'?new Set():null); i++; }
      else if(ch==='}'||ch===']') { wireAssert(stack.length>0); stack.pop(); i++; }
      else if(ch==='"') {
        let start=i++; let closed=false;
        while(i<text.length) { if(text[i]==='\\') { i+=2; continue; } if(text[i++]==='"') { closed=true;break; } }
        wireAssert(closed); let next=i; while(/[\t\r\n ]/.test(text[next]||'x')) next++;
        if(text[next]===':') { const key=JSON.parse(text.slice(start,i)); const set=stack[stack.length-1]; wireAssert(set instanceof Set && !set.has(key) && key.length<=128);set.add(key); }
      } else if(ch==='-'||/[0-9]/.test(ch)) {
        const start=i++;while(i<text.length&&/[0-9.eE+-]/.test(text[i]))i++;const token=text.slice(start,i);
        wireAssert(/^(0|[1-9][0-9]*)$/.test(token)); wireAssert(Number.isSafeInteger(Number(token)));
      } else i++;
    }
    wireAssert(stack.length===0);const value=JSON.parse(text);let count=60000;
    function check(v,depth) {
      wireAssert(count-->0 && depth<=16 && v!==null);
      if(typeof v==='string') { wireAssert(new TextEncoder().encode(v).length<=16384 && !/[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/u.test(v)); }
      else if(typeof v==='object') { for(const x of Object.values(v))check(x,depth+1); }
    }
    check(value,0);return value;
  }
  function manifest(text) {
    const m=strict(text);keys(m,['version','report_id','captured_at','category','scope','client','capture','components','privacy','files']);
    wireAssert(m.version===version && uuid(m.report_id));
    wireAssert(typeof m.captured_at==='string' && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(m.captured_at) && new Date(m.captured_at).toISOString().replace('.000Z','Z')===m.captured_at);
    one(m.category,['playback','connection','interface','other']);one(m.scope,['anonymous','viewer','administrator']);
    keys(m.client,['platform','app_version','build','os_version','device_model']);one(m.client.platform,['web','browser_tv','ios','ipados','tvos','android','android_tv']);
    for(const k of ['app_version','build','os_version','device_model'])wireAssert(typeof m.client[k]==='string'&&/^[A-Za-z0-9._+-]{1,64}$/.test(m.client[k]));
    keys(m.capture,['mode','window_ms','dropped_events','persistence']);one(m.capture.mode,['ordinary','reproduction']);integer(m.capture.window_ms,900000);wireAssert(decimal(m.capture.dropped_events));one(m.capture.persistence,['available','memory_only','unavailable']);
    wireAssert(Array.isArray(m.components)&&m.components.length>0&&m.components.length<=16);let componentNames=new Set();
    for(const c of m.components) { keys(c,['name','state'],['reason']);one(c.name,['client','server','workers','connection','platform','clock']);wireAssert(!componentNames.has(c.name));componentNames.add(c.name);one(c.state,['complete','partial','unavailable']);if(c.state==='complete')wireAssert(!Object.hasOwn(c,'reason'));else one(c.reason,reasons); }
    wireAssert(componentNames.has('client'));keys(m.privacy,['titles_included','attachments_included']);for(const v of Object.values(m.privacy))wireAssert(typeof v==='boolean');
    wireAssert(Array.isArray(m.files)&&m.files.length>=3&&m.files.length<32);let entries=new Set(),total=0;
    for(const f of m.files) { keys(f,['name','size_bytes','sha256']);one(f.name,names);wireAssert(!entries.has(f.name));entries.add(f.name);integer(f.size_bytes,8388608);total+=f.size_bytes;wireAssert(typeof f.sha256==='string'&&/^[0-9a-f]{64}$/.test(f.sha256)); }
    wireAssert(total<=67108864&&['summary.txt','description.txt','client-events.jsonl'].every(n=>entries.has(n))&&m.privacy.attachments_included===entries.has('diagnostics/platform.json'));return m;
  }
  const enums = {
    source_codec: ['unknown','h264','hevc','av1','vp9','aac','ac3','eac3','dts','truehd','opus','flac','pcm','other'],
    delivered_codec: ['unknown','h264','hevc','av1','vp9','aac','ac3','eac3','dts','truehd','opus','flac','pcm','other'],
    audio_codec: ['unknown','h264','hevc','av1','vp9','aac','ac3','eac3','dts','truehd','opus','flac','pcm','other'],
    render_codec: ['unknown','h264','hevc','av1','vp9','aac','ac3','eac3','dts','truehd','opus','flac','pcm','other'],
    source_range: ['unknown','sdr','hdr10','hlg','dv'], delivered_range: ['unknown','sdr','hdr10','hlg','dv'], render_range: ['unknown','sdr','hdr10','hlg','dv'],
    mode: ['unknown','direct','remux','transcode'],
    failure: [...reasons,'network','tls','dns','connect','authentication','http','decode','delivery','process_exit','browser_network'],
    reason: [...reasons,'network','tls','dns','connect','authentication','http','decode','delivery','process_exit','browser_network'],
    action: ['play','pause','stop','seek','audio','subtitle','quality','navigate','report','reproduce','cancel','check'],
    state: ['unknown','starting','playing','paused','waiting','stalled','recovered','failed','stopped','foreground','background','interrupted','clean_shutdown'],
    route: ['auth','browse','playback','live_tv','settings','diagnostics','support','other'], method: ['GET','POST','PUT','DELETE','HEAD'],
    phase: ['dns','connect','tls','auth','readiness','delivery','unavailable'],
    code: [...codes,...reservedCodes],
  };
  function event(text) {
    const e=strict(text,2048);keys(e,['run_id','sequence','utc','elapsed_ms','domain','kind','facts']);
    wireAssert(uuid(e.run_id)&&decimal(e.sequence));
    wireAssert(typeof e.utc==='string'&&/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(e.utc)&&new Date(e.utc).toISOString().replace('.000Z','Z')===e.utc);
    integer(e.elapsed_ms,604800000);one(e.domain,['ui','network','playback','producer','lifecycle','coverage']);one(e.kind,['action','state','sample','error','terminal','request','availability']);
    wireAssert(e.facts&&typeof e.facts==='object'&&!Array.isArray(e.facts)&&Object.keys(e.facts).length<=16);
    for(const [key,value] of Object.entries(e.facts)) {
      if(enums[key])one(value,enums[key]);
      else if(['duration_ms','playhead_ms','headroom_ms','width','height','retry_count','clock_ahead_ms','clock_behind_ms','clock_uncertainty_ms','active_producers','hw_slots','hw_max'].includes(key))integer(value,604800000);
      else if(key==='status'){integer(value,599);wireAssert(value===0||value>=100);}
      else if(['frame_count','dropped_frames','dropped_events'].includes(key))wireAssert(decimal(value));
      else if(key==='observed')wireAssert(typeof value==='boolean');
      else if(['app_version','build'].includes(key))wireAssert(typeof value==='string'&&/^[A-Za-z0-9._+-]{1,64}$/.test(value));
      else if(key==='correlation')wireAssert(typeof value==='string'&&/^s-[a-f0-9]{64}$/.test(value));
      else if(key==='node')wireAssert(typeof value==='string'&&/^node-[1-8]$/.test(value));
      else wireAssert(false);
    }
    // A code is what a server answered a refused request with.
    if(Object.hasOwn(e.facts,'code'))wireAssert(e.domain==='network'&&e.kind==='request'&&e.facts.status>=400);
    return e;
  }

  function summary(m) {
    return `Cinema diagnostic report ${m.report_id}\nCaptured: ${m.captured_at}\nCategory: ${m.category}\nClient: ${m.client.platform} ${m.client.app_version} build ${m.client.build}\nCapture: ${m.capture.mode} (${m.capture.window_ms} ms); dropped ${m.capture.dropped_events}; persistence ${m.capture.persistence}\n${m.components.map(c=>`${c.name}: ${c.state}${c.reason?` (${c.reason})`:''}`).join('\n')}\nComplete describes collection scope, not retained history.\n`;
  }
  return Object.freeze({version,reasons,codes:Object.freeze([...codes,...reservedCodes]),code,names,strict,manifest,event,summary,decimal,uuid});
})();
