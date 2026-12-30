"use strict";
// Decisions describe delivery; they never acquire a B session or start media.
const SHARED_DECISION=(()=>{
  const MAX=4*1024*1024,REQUEST_MAX=128*1024;
  let contexts=new WeakMap(),accepted=new WeakMap(),bases=new WeakMap();const watches=new Map(),jobs=new Set();let watchAuth=AUTH_GENERATION;
  const fail=(stage="client_contract")=>{
    // Only call-site constants enter diagnostics: never log peer payloads,
    // opaque locators, credentials or local file paths.
    console.warn("Shared playback response refused",{stage});
    throw Object.assign(new Error("Shared decision unavailable"),{code:"sharing_client_contract",stage});
  };
  // Keep the closed server reason instead of presenting every failed Start as
  // a decision failure. Peer messages and arbitrary response text stay private.
  function refusal(status,value,mode){
    const messages={sharing_source_unavailable:"Cinema could not reach the sharing host to load this file. Check that it is awake and connected, then try again.",
      sharing_metadata_capacity:"The sharing host is busy loading library details. Try again shortly.",
      sharing_start_unresolved:"The sharing host could not confirm playback preparation.",
      // This server names which side stopped a Start; `step` and `reason` beside
      // the code say where, for the network view and the server log.
      sharing_start_receiver_refused:"This server could not finish preparing shared playback.",
      sharing_start_source_failed:"The sharing host could not finish preparing playback.",
      sharing_start_source_invalid:"The sharing host answered in a way this server could not use.",
      sharing_start_stopped:"Shared playback stopped before it was ready. Try again.",
      sharing_start_unavailable:"The sharing host is unavailable for playback.",
      sharing_start_deadline:"The sharing host took too long to prepare playback.",
      sharing_start_capacity:"This server is busy with other shared playback. Try again shortly.",
      sharing_start_conflict:"This shared playback request changed. Reopen the item and try again.",
      sharing_start_unsupported:"This shared playback change is not available yet.",
      // An older sharing host, or a Profile 5 title it would have to
      // re-encode, still answers this; every other Dolby Vision title plays.
      sharing_start_dolby_vision_unsupported:"The sharing host cannot prepare this Dolby Vision title yet.",
      sharing_decision_unavailable:"The sharing host could not determine how to play this file.",
      // A Plex server's own refusals. None is 401/403: those retire this
      // viewer's authorization, and a Plex refusal leaves it intact.
      sharing_plex_remote_not_allowed:"This Plex server does not allow playback away from its home network.",
      // Not final: the player decides once more with force=transcode, so this
      // shows only when that re-decide is refused too.
      sharing_plex_direct_unavailable:"This Plex server will not play this file directly.",
      // A Plex server shared with the administrator who imported it plays
      // under each viewer's own linked Plex account (T4c).
      sharing_plex_viewer_link_required:"To watch from this Plex server, link a Plex account it is shared with under Settings → Account.",
      sharing_plex_viewer_address_unverified:"This server cannot confirm where you are watching from, so it cannot play from this Plex server.",
      sharing_plex_subtitle_unsupported:"Subtitles from this Plex server can only be burned in. Choose burned-in subtitles to play with them.",
      // The account a Plex title plays as (T4b): the viewer's own link, or
      // the import's. The import's copy is chosen for an administrator below.
      sharing_plex_viewer_relink_required:"Plex no longer accepts your linked Plex account. Link it again under Settings → Account to play from this Plex server.",
      sharing_plex_viewer_not_permitted:"Your Plex account cannot play this title from this Plex server.",
      sharing_plex_viewer_token_rejected:"This Plex server refused your Plex account. Try again later, or ask the server's owner to check your access.",
      sharing_plex_token_rejected:"This Plex server no longer accepts Cinema's sign-in. An administrator needs to refresh the Plex import.",
      sharing_plex_account_unavailable:"Plex could not confirm your linked Plex account right now. Try again shortly.",
      // The sharing host's own refusal of the title, relayed by this server.
      copy_range_input_limit:"This file's video is too large for the sharing host to stream as it is. Convert it to play.",
      copy_observation_skew:"The sharing host could not keep this file's audio and video in step to stream it as it is. Convert it to play.",
      hevc_configuration_unsupported:"This file's HEVC video settings are ones the sharing host cannot stream as they are. Convert it to play.",
      source_declaration_unsupported:"This file's video header describes it differently from its pictures, so the sharing host cannot stream it as it is. Convert it to play.",
      copy_recipe_disagrees:"The sharing host could not copy this file's video the way it planned to stream it. Convert it to play.",
      copy_target_exceeded:"This file's keyframes are too far apart for the sharing host to stream it as it is. Convert it to play.",
      copy_clock_unknown:"The sharing host could not read this file's timing to stream it.",
      copy_sync_unverified:"The sharing host could not line up this file's audio and video at that position.",
      // A busy host past the decision's wait: stopped with Try again, never a
      // "still starting" surface, because nothing retries a decision itself.
      sharing_decision_busy:"The sharing host is busy. Try again shortly.",
      // A request the viewer's server cannot verify, such as a locator from
      // before the share changed.
      sharing_invalid_request:"This shared playback request is no longer valid. Reopen the item and try again.",
      // A local create's retryable "not yet" codes, which B answers only to a
      // Start that sent its start clock.
      startup_timeout:"The sharing host is still preparing this stream.",
      media_session_overloaded:"The sharing host is busy starting other streams. Retrying shortly."};
    // Why the sharing host's own server failed, when it says: a closed,
    // source-neutral set on the generic codes (A-30C5F960).
    const reasons={source_unreachable:"The server this file is shared from isn't reachable right now. Try again later.",
      source_credentials_rejected:"The server this file is shared from no longer accepts Cinema's sign-in. An administrator needs to reconnect it.",
      source_access_refused:"The server this file is shared from refused access. Its owner may have changed what is shared.",
      source_protocol:"The server this file is shared from answered in a way Cinema does not understand."};
    // An administrator is told what to do about a dead import token, anyone
    // else whom to ask (A-29363311).
    const admin={sharing_plex_token_rejected:"This Plex server no longer accepts Cinema's sign-in. The administrator who imported it can refresh it under Settings → Account → Your Plex servers; anyone else disconnects it under Settings → Sharing, imports it again and assigns its libraries again."};
    const code=typeof value?.code==="string"&&Object.hasOwn(messages,value.code)?value.code:null;
    const reason=(code==="sharing_source_unavailable"||code==="sharing_decision_unavailable")&&typeof value?.reason==="string"&&Object.hasOwn(reasons,value.reason)?value.reason:null;
    const isAdmin=typeof ME!=="undefined"&&!!ME?.is_admin;
    const message=status===401||status===403?"Shared playback authorization is no longer available.":
      reason?reasons[reason]:code&&isAdmin&&Object.hasOwn(admin,code)?admin[code]:
      code?messages[code]:mode==="start"||mode==="restart"?"Shared playback could not prepare.":"Shared decision unavailable";
    console.warn("Shared playback request refused",{status,mode,code:code||"unrecognized_refusal"});
    // A "not yet" carries the same `streamFailure` a Local create's refusal
    // does, parsed by the same parser from this closed code and fixed sentence
    // (never the peer's prose), so the create ladder retries it like a Local
    // one. Terminal shared refusals keep their existing handling.
    const streamFailure=code==="startup_timeout"||code==="media_session_overloaded"?PlaybackPolicy.parseStreamFailure({status,body:JSON.stringify({code,message})}):null;
    throw Object.assign(new Error(message),{status,...(code?{code}:{}),...(reason?{reason}:{}),...(streamFailure?{streamFailure}:{})});
  }
  function authorized(c){return c.auth===AUTH_GENERATION&&c.token===TOKEN&&c.origin===API;}
  function current(c){return c.auth===AUTH_GENERATION&&c.token===TOKEN&&c.origin===API&&c.generation===PAGE_RENDER_GENERATION&&c.route===location.hash;}
  function capture(){const c=Object.freeze({auth:AUTH_GENERATION,token:TOKEN,origin:API,generation:PAGE_RENDER_GENERATION,route:location.hash});if(!c.token||!current(c))fail();origin(c);return c;}
  function origin(c){const u=new URL(c.origin,location.href);if(!["http:","https:"].includes(u.protocol)||u.username||u.password||u.search||u.hash||u.pathname!=="/api/v1")fail();return u.origin;}
  function retire(){contexts=new WeakMap();for(const j of jobs){j.controller.abort();j.reader?.cancel().catch(()=>{});}}
  function retireAuthorization(){retire();accepted=new WeakMap();bases=new WeakMap();}
  function copy(value){if(Array.isArray(value))return Object.freeze(value.map(copy));if(value&&typeof value==="object"){const o=Object.create(null);for(const [k,v]of Object.entries(value))o[k]=copy(v);return Object.freeze(o);}return value;}
  // Engine fields stay numbers where exact, while future/identity integers that
  // cannot be represented by Number remain lossless BigInts.
  function engine(value){if(typeof value==="bigint"&&value>=BigInt(Number.MIN_SAFE_INTEGER)&&value<=BigInt(Number.MAX_SAFE_INTEGER))return Number(value);if(Array.isArray(value))return value.map(engine);if(value&&typeof value==="object"){const o=Object.create(null);for(const [k,v]of Object.entries(value))o[k]=engine(v);return o;}return value;}
  async function read(path,c,body=null,signal=null,mode="page",conflict=false,startupRemainingMs=null){
    const valid=()=>mode==="session"||mode==="restart"?authorized(c):current(c);
    if(!valid()||signal?.aborted)fail("request_lifecycle");const controller=new AbortController(),job={controller,reader:null};jobs.add(job);
    const abort=()=>controller.abort();signal?.addEventListener("abort",abort,{once:true});const timer=setTimeout(abort,mode==="start"||mode==="restart"?310000:30000);
    // Recorded like api()'s requests: the closed code only, and only while the
    // sign-in that sent it is still the current one.
    const method=body===null?"GET":"POST",route=diagnosticRouteFor(path.replace(/^\/api\/v1/,"")),started=performance.now();
    const observe=(status,code)=>{if(authorized(c))observeDiagnosticResponse(route,method,status,started,code);};
    const refuse=(status,value)=>{observe(status,value?.code);refusal(status,value,mode);};
    try{
      const expected=origin(c)+path,response=await fetch(expected,{method:body===null?"GET":"POST",headers:{authorization:"Bearer "+c.token,...startupRemainingHeaders(startupRemainingMs),...(body===null?{}:{"content-type":"application/json"})},...(body===null?{}:{body}),credentials:"omit",cache:"no-store",redirect:"error",signal:controller.signal}).catch(error=>{if(authorized(c))observeDiagnosticRequest("network","error",{route,method,duration_ms:Math.round(performance.now()-started),failure:controller.signal.aborted?"cancelled":"browser_network"});throw error;});
      if(!valid()||controller.signal.aborted||response.redirected||response.url!==expected){await response.body?.cancel();fail("response_origin_or_lifecycle");}
      if(response.status===401||response.status===403){retireAuthorization();void response.body?.cancel().catch(()=>{});refuse(response.status,null);}
      const rejected=response.status!==200&&!(conflict&&response.status===409),maximum=rejected?16384:MAX;
      const declared=response.headers.get("content-length");if(declared!==null&&(!/^(0|[1-9][0-9]*)$/.test(declared)||BigInt(declared)>BigInt(maximum))){await response.body?.cancel();if(rejected){if(response.status===401||response.status===403)retire();refuse(response.status,null);}fail();}
      const reader=response.body?.getReader();if(!reader)fail();job.reader=reader;const chunks=[];let length=0;
      try{for(;;){const p=await reader.read();if(!valid()||controller.signal.aborted)fail();if(p.done)break;if(!(p.value instanceof Uint8Array))fail();length+=p.value.byteLength;if(length>maximum){if(rejected){if(response.status===401||response.status===403)retire();refuse(response.status,null);}fail();}chunks.push(p.value);}}
      catch(e){await reader.cancel().catch(()=>{});throw e;}finally{job.reader=null;reader.releaseLock();}
      if(!valid()||controller.signal.aborted)fail();const bytes=new Uint8Array(length);let offset=0;for(const p of chunks){bytes.set(p,offset);offset+=p.byteLength;}
      let value;
      try{value=sharingJSON(new TextDecoder("utf-8",{fatal:true}).decode(bytes));}
      catch(error){if(!rejected)throw error;}
      if(rejected){if(response.status===401||response.status===403)retire();refuse(response.status,value);}
      observe(response.status,value?.code);
      return conflict?{status:response.status,value}:value;
    }finally{clearTimeout(timer);signal?.removeEventListener("abort",abort);jobs.delete(job);}
  }
  async function details(reference,signal=null){
    const ref=sharedCatalogueReference(reference),c=capture();
    const detail=await read(`/api/v1/shared/imports/${ref.import_id}/items/${ref.item_id}`,c,null,signal);
    if(!current(c))fail("details_lifecycle");
    if(detail.item?.source!=="shared"||JSON.stringify(sharedCatalogueReference(detail.item?.reference))!==JSON.stringify(ref))fail("details_identity");
    if(!Array.isArray(detail.files)||detail.files.length>64)fail("details_files");
    const lifecycle=sharingInteger(detail.lifecycle_generation),watch=watchState(ref,detail.watch),files=detail.files.map(file=>{
      const context=sharedPlaybackFileContextFromDetail(ref,file,lifecycle);contexts.set(context,{...c,watch});return Object.freeze({file:copy(engine(file)),context});
    });
    return Object.freeze({detail:copy(engine(detail)),files:Object.freeze(files)});
  }
  function integer(value){const n=typeof value==="bigint"?value:typeof value==="number"&&Number.isSafeInteger(value)?BigInt(value):null;if(n===null||n<0n||n>BigInt(Number.MAX_SAFE_INTEGER))fail("watch_integer");return Number(n);}
  function watchState(ref,watch){
    if(watchAuth!==AUTH_GENERATION){watches.clear();watchAuth=AUTH_GENERATION;}
    const key=JSON.stringify([ref.server_id,ref.catalogue_epoch,ref.item_id]);
    let state=watches.get(key);if(!state){if(watches.size>=256)fail();state={sequence:0,pending:null,busy:false,resync:false,floor:null};watches.set(key,state);}
    if(watch!=null)state.sequence=Math.max(state.sequence,integer(watch.sequence));return state;
  }
  function unsupported(){throw Object.assign(new Error("This shared playback change is not available yet."),{code:"sharing_start_unsupported"});}
  // A started session is never replaced in place: the Source stages no
  // successor. A fresh Start from a bound context -- a directed quality, audio
  // or subtitle change B declined with `preparation: none`, an expired direct
  // play resumed, a compatibility move to HLS -- is a new initial Start of the
  // file it was bound to, under the accepted login, with no lineage fields. B
  // supersedes the old session only once the new one is published. The new
  // context keeps the same accepted record, so its ordered watch state (the
  // progress sequence) carries on instead of being re-seeded. Like progress,
  // it outlives browsing but not an account change.
  async function start(context,body,signal=null,startupRemainingMs=null){
    const restart=!!context?.session_id,base=restart?bases.get(context):context,c=restart?accepted.get(context):contexts.get(base);
    if(!c||!base||base.session_id||(restart?!authorized(c):!current(c)))fail();playbackFileContext(base);
    if(!body||typeof body!=="object"||Array.isArray(body))fail();
    for(const field of ["previous_session_id","control_sequence","reopen_reason","intent","candidate_id"])if(body[field]!=null)unsupported();
    // A burn, an HDR10 ask and a Dolby Vision preservation ask ride the
    // ordinary Start: the Source owns the burn's sidecar and fonts and plans
    // the grade from these caps itself, clamped to this ask as Local is.
    if(body.subtitle_burn!=null&&(!Number.isSafeInteger(body.subtitle_burn)||body.subtitle_burn<0||body.subtitle_burn>4095||body.native_subtitles===true))unsupported();
    if(body.hdr10!=null&&typeof body.hdr10!=="boolean")unsupported();
    const direct=body.presentation==="direct";
    if(body.presentation!=null&&body.presentation!=="vod"&&!direct||direct&&(body.native_subtitles===true||body.subtitle_burn!=null))unsupported();
    if(body.caps?.v!==2||typeof body.playback_id!=="string"||!body.playback_id||body.playback_id.length>128||/[\u0000-\u001f\u007f]/.test(body.playback_id)
      ||typeof body.request_id!=="string"||! /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(body.request_id))fail("start_identity");
    const text=JSON.stringify(body);if(new TextEncoder().encode(text).length>24*1024)fail();
    const raw=await read(playbackFileUrl(base,"hls/sessions"),c,text,signal,restart?"restart":"start",false,startupRemainingMs),response=engine(raw);
    if(restart?!authorized(c):!current(c))fail();
    const bound=direct?sharedPlaybackDirectStartContext(base,response):sharedPlaybackStartContext(base,response,body);accepted.set(bound,c);bases.set(bound,base);
    if(c.watch.pending&&c.watch.pending.session_id!==bound.session_id)c.watch.pending=null;
    Object.defineProperty(response,"_sharedContext",{value:bound,enumerable:false});return response;
  }
  // B's prepared successor of a started HLS session, offered on the
  // predecessor's control channel, binds under the accepted login before
  // anything is primed. It keeps the same accepted record, so once the client
  // commits to it the ordered watch state carries on and a later reopen starts
  // from it like any bound context. Nothing is sent: B started it.
  function successor(context,action){
    const c=accepted.get(context),base=bases.get(context);
    if(!c||!base||!authorized(c))fail();
    const bound=sharedPlaybackSuccessorContext(base,context,action);accepted.set(bound,c);bases.set(bound,base);return bound;
  }
  async function resync(context,c,state){
    const fresh=await read(`/api/v1/shared/imports/${context.source_ref.import_id}/items/${context.source_ref.item_id}`,c,null,null,"session");
    if(fresh.item?.source!=="shared"||JSON.stringify(sharedCatalogueReference(fresh.item.reference))!==JSON.stringify(context.source_ref)||sharingInteger(fresh.lifecycle_generation)!==context.lifecycle_generation)fail();
    if(fresh.watch!=null)state.sequence=Math.max(state.sequence,integer(fresh.watch.sequence));
    if(state.floor!=null)state.sequence=Math.max(state.sequence,state.floor);state.resync=false;state.floor=null;
  }
  async function progress(context,position,duration,watched=false){
    const c=accepted.get(context);if(!c||!authorized(c)||!context.session_id)fail();playbackFileContext(context);
    const state=c.watch;if(!state||state.busy)return false;
    const position_ms=integer(position),duration_ms=duration==null?null:integer(duration);if(typeof watched!=="boolean")fail();
    state.busy=true;
    try{
      if(state.resync){await resync(context,c,state);return false;}
      // A retained beat belongs to the session it named. One for a session
      // the player has left (a committed handoff, a reopen) is never resent
      // under another; the next beat names the current session.
      if(state.pending&&state.pending.session_id!==context.session_id)state.pending=null;
      if(!state.pending){if(state.sequence>=Number.MAX_SAFE_INTEGER)fail();state.pending=Object.freeze({session_id:context.session_id,sequence:++state.sequence,position_ms,duration_ms,watched});}
      // An uncertain send retries exactly; a later beat never renumbers the
      // retained payload or overwrites newer Source/item history after409.
      const pending=state.pending,result=await read(`/api/v1/shared/imports/${context.source_ref.import_id}/items/${context.source_ref.item_id}/progress`,c,JSON.stringify(pending),null,"session",true);
      if(result.status===409){
        if(!["sharing_progress_stale","sharing_progress_conflict"].includes(result.value?.code))fail();
        state.floor=result.value.current_sequence==null?null:integer(result.value.current_sequence);
        state.pending=null;state.resync=true;await resync(context,c,state);return false;
      }
      if(state.pending===pending)state.pending=null;return pending.position_ms===position_ms&&pending.duration_ms===duration_ms&&pending.watched===watched;
    }finally{state.busy=false;}
  }
  function query(value){
    if(!value||typeof value!=="object"||Array.isArray(value))fail();const q={...value};
    for(const [k,v]of Object.entries(q)){
      if(k==="force"){if(!["auto","original","transcode"].includes(v))fail();}
      else{const min=k==="subtitle"?-1:k==="audio_offset_ms"?-15000:0,max=k==="audio_offset_ms"?15000:4095;
        if(!["audio","subtitle","audio_offset_ms"].includes(k)||typeof v!=="number"||!Number.isInteger(v)||v<min||v>max)fail();}
    }return q;
  }
  function descriptive(url,context){
    if(typeof url!=="string")fail();if(url===context.file_base+"/direct"||url===context.file_base+"/hls/sessions")return;
    const prefix=context.file_base+"/stream.mp4";if(url===prefix||url.startsWith(prefix+"?audio=")&&/^(0|[1-9][0-9]{0,3})$/.test(url.slice(prefix.length+7))&&Number(url.slice(prefix.length+7))<=4095)return;fail();
  }
  function validate(raw,context){
    const ref=raw?.reference;
    if(raw?.file_id!==context.source_file_id||!ref||ref.file_id!==context.source_file_id||ref.revision!==context.file_revision||ref.lifecycle_generation!==context.lifecycle_generation||JSON.stringify(sharedCatalogueReference(ref.item))!==JSON.stringify(context.source_ref))fail("decision_identity");
    if(!["direct_play","remux","transcode"].includes(raw.method)||raw.delivery?.mode!==(raw.method==="direct_play"?"direct":raw.method))fail("decision_delivery");
    descriptive(raw.play_url,context);
    for(const k of ["url","sessions_url"]){if(raw.delivery[k]!=null){descriptive(raw.delivery[k],context);if(k==="sessions_url"&&raw.delivery[k]!==context.file_base+"/hls/sessions")fail();}}
    const decision=engine(raw);decision.reference.lifecycle_generation=ref.lifecycle_generation;return decision;
  }
  // A bound context (a reopen of a started session) asks about its base file
  // under the accepted login, the same rule its fresh Start follows.
  async function decision(context,selection={force:"auto"},signal=null,incumbent=null){
    const bound=!!context?.session_id,base=bound?bases.get(context):context,c=bound?accepted.get(context):contexts.get(context),valid=()=>bound?authorized(c):current(c);
    if(!c||!base||!valid())fail();playbackFileContext(base);const q=query(selection);
    const caps=currentCapsDocument(incumbent);if(caps?.v!==2)fail();const body=JSON.stringify({caps});if(new TextEncoder().encode(body).length>REQUEST_MAX)fail();
    const snapshot=copy(JSON.parse(body).caps),raw=await read(playbackFileUrl(base,"decision",q),c,body,signal,bound?"session":"page");
    if((bound?accepted.get(context):contexts.get(context))!==c||!valid())fail();const result=validate(raw,base);
    Object.defineProperty(result,"_capsSnapshot",{value:snapshot,enumerable:false});return result;
  }
  // A forced re-decide that still offers direct play ends the open with the
  // same typed refusal a second direct Start would answer.
  function plexDirectUnavailable(){try{refusal(422,{code:"sharing_plex_direct_unavailable"},"start");}catch(error){return error;}}
  return Object.freeze({details,decision,start,successor,progress,retire,plexDirectUnavailable});
})();
function sharedDecisionRetire(){SHARED_DECISION.retire();}
