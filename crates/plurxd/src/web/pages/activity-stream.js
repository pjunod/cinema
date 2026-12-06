"use strict";
// ---- Now playing: the Stream cell -----------------------------------------
// One delivery, read as a card rather than as a " · "-joined run-on. The old
// cell printed every session fact it had in the order the code happened to
// test them — "explicit lease 30s · demand active · position 1693s · client
// runway 43s · production explicit_demand · producer attempt 1 · playlist
// ready · published segment 114 · next sequence 115 · produced ahead 59s ·
// target 73s · active · held (time) · 6 suspends" — so the three questions an
// operator actually brings to this page (is it playing, is the server keeping
// up, is it held and why) were answered somewhere in the middle of a sentence
// of sequence numbers. Now: a state pill answers the first, a strip of named
// meters answers the second (the same labels the player's info panel uses —
// Position, Server ahead, Client runway, Delivery rate, Suspends), the pill's
// clause answers the third, and every sequence number keeps its place behind
// a "Technical details" disclosure that stays open across the 4 s repaint.
//
// A direct play or a progressive remux has no session behind it and renders
// only the headline and whatever delivery numbers it has; nothing here
// invents a state for a stream that never reported one.
function activityMethodLabel(method,encoder){
  const name=({direct:"Direct play",remux:"Remux","hls-copy":"HLS copy",transcode:"Transcode"})[method]||method||"";
  return encoder==="cached"?`${name} · cached`:name;
}
function activityObservedVodSession(session){
  if(!session||session.presentation!=="vod"||!session.vod_observation)return session;
  const o=session.vod_observation;
  return Object.assign({},session,{control_demand:o.control_demand,render_state:o.render_state,
    reported_position_ms:o.position_ms,client_runway_ms:o.client_runway_ms,
    producer_state:o.producer_state,hold_reason:o.producer_hold,suspended:o.producer_state==="held"});
}
function activityStreamState(session){
  if(!session) return null;
  if(session.presentation==="vod"){
    const o=session.vod_observation;
    if(!o)return {cls:"idle",label:"Unobserved"};
    session=activityObservedVodSession(session);
    if(o.producer_state==="failed")return {cls:"bad",label:"Producer failed"};
    if(o.render_state==="failed"||o.render_state==="stalled")return {cls:"bad",label:o.render_state==="failed"?"Client failed":"Client stalled"};
    if(o.control_age_ms==null)return {cls:"idle",label:"Client unobserved",why:o.producer_hold?`producer held · ${o.producer_hold}`:""};
    if(o.control_age_ms>30000)return {cls:"idle",label:"Client observation stale"};
    if(o.control_demand!=="hold"&&o.render_state!=="rendering")return {cls:"wait",label:"Client waiting",why:o.producer_hold?`producer held · ${o.producer_hold}`:""};
  }
  // `lease_state` is "active" for a live lease and "unavailable" for a legacy
  // viewer with no actor at all; only the terminal verdicts are news.
  const terminal=({ended:"ended",expired:"expired",startup_expired:"startup expired",pause_expired:"pause expired",authority_fenced:"authority fenced",released:"released",stopped:"stopped"})[session.lease_state];
  if(terminal) return {cls:"bad",label:`Lease ${terminal}`};
  const hold=!session.suspended?""
    :({demand:"viewer has enough",time:"reserve full",bytes:"per-stream byte limit",
       global:"global scratch limit"})[session.hold_reason]||session.hold_reason||"limit";
  // Failures outrank everything but a dead lease: the old sentence never
  // claimed a verdict, the pill does, so it must not say Active over a
  // producer that has already died.
  if(session.producer_state==="failed") return {cls:"bad",label:"Producer failed"};
  if(session.render_state==="failed") return {cls:"bad",label:"Client failed",why:hold?`held · ${hold}`:""};
  // A stalled client under a server hold is the freeze signature; the pill
  // leads with the client and carries the hold as its clause.
  if(session.render_state==="stalled") return {cls:"bad",label:"Client stalled",why:hold?`held · ${hold}`:""};
  // A viewer's own hold becomes a `demand` suspension on the server, so the
  // viewer's intent is read before the suspension it caused.
  if(session.control_demand==="hold") return {cls:"idle",label:"Paused",why:"viewer asked to hold"};
  if(session.control_demand==="end"||session.render_state==="ended") return {cls:"idle",label:"Ending"};
  if(hold) return {cls:"hold",label:"Holding",why:hold};
  if(session.playlist_ready===false) return {cls:"wait",label:"Starting",why:"playlist not published yet"};
  if(Number.isSafeInteger(session.production_ahead_seconds)&&session.production_ahead_seconds<0)
    return {cls:"bad",label:"Behind",why:`${Math.abs(session.production_ahead_seconds)} s deficit`};
  return {cls:"active",label:"Active"};
}
// The meters. Each is {k,v,of?,tone?,bar?}: a label, a tabular value, an
// optional "of N" clause, a tone for the value, and an optional 0..1 fill.
function activityStreamMeters(de,session){
  const out=[];
  const secs=ms=>`${Math.max(0,Math.round(ms/1000))} s`;
  if(session){
    if(Number.isSafeInteger(session.reported_position_ms))
      out.push({k:"Position",v:clockFromSec(session.reported_position_ms/1000)});
    // Two reserves, under the two labels the player's info panel uses for
    // them, so the pages never disagree about a number. Server ahead is the
    // physical published media beyond the client's download frontier; the
    // Demand window is the explicit policy's production against its target,
    // measured from the viewer's reported playhead, and can run negative.
    if(Number.isSafeInteger(session.ahead_seconds))
      out.push({k:"Server ahead",v:`${Math.max(0,session.ahead_seconds)} s`,
        tone:session.ahead_seconds<=0&&!session.suspended?"warn":""});
    if(session.production_policy==="explicit_demand"){
      const ahead=session.production_ahead_seconds;
      const target=Number.isSafeInteger(session.production_target_seconds)&&session.production_target_seconds>0
        ?session.production_target_seconds:null;
      if(Number.isSafeInteger(ahead)){
        const ratio=target?Math.max(0,ahead)/target:null;
        const tone=ahead<0?"bad":session.suspended||ratio==null?"":ratio<0.25?"warn":"good";
        out.push({k:"Demand window",v:ahead<0?`−${Math.abs(ahead)} s`:`${ahead} s`,
          of:target?`of ${target} s`:"",tone,bar:ratio==null?null:Math.min(1,ratio)});
      }else out.push({k:"Demand window",v:"—",of:"waiting for publication",tone:"warn"});
    }
    if(Number.isSafeInteger(session.client_runway_ms)){
      const runway=session.client_runway_ms;
      out.push({k:"Client runway",v:secs(runway),tone:runway<5000?"bad":runway<12000?"warn":""});
    }
    if(session.suspend_count)
      out.push({k:"Suspends",v:String(session.suspend_count),tone:session.suspended?"warn":""});
  }
  const bps=de.delivered_bps!=null?de.delivered_bps:session&&session.delivered_bps;
  const bytes=de.delivered_bytes!=null?de.delivered_bytes:session&&session.delivered_bytes;
  if(bps!=null||bytes!=null){
    const idle=session&&session.delivered_idle_ms>15000;
    out.push({k:"Delivery rate",v:bps!=null?(bps===0?"0 Mb/s":fmtMbps(bps)):"—",of:[bytes!=null?fmtBytes(bytes):"",idle?"idle":""].filter(Boolean).join(" · ")});
  }
  return out;
}
// Everything the run-on used to say, as label/value pairs. Sequence numbers,
// attempts and lease mechanics are what a bug report wants and what a glance
// does not, so they live behind the disclosure — none of them are lost.
function activityStreamDetails(session){
  if(!session) return [];
  const rows=[];
  if(session.lease_mode){
    const timeout=Number.isSafeInteger(session.lease_timeout_ms)?` · ${Math.round(session.lease_timeout_ms/1000)} s`:"";
    rows.push(["Lease",`${session.lease_mode}${timeout}${session.lease_state?` · ${session.lease_state}`:""}`]);
  }
  if(session.control_demand) rows.push(["Demand",session.control_demand]);
  if(session.production_policy) rows.push(["Policy",String(session.production_policy).replace(/_/g," ")]);
  if(Number.isSafeInteger(session.production_target_seconds)&&session.production_target_seconds>0) rows.push(["Target",`${session.production_target_seconds} s`]);
  if(session.suspended){
    const release=session.hold_reason==="time"&&session.resume_below_seconds!=null?`resumes below ${session.resume_below_seconds} s`
      :session.resume_below_bytes!=null?`resumes below ${fmtBytes(session.resume_below_bytes)||"0 B"}`:"";
    rows.push(["Hold reason",`${session.hold_reason||"limit"}${release?` · ${release}`:""}`]);
  }
  if(session.presentation==="vod"&&session.vod_observation){
    const age=session.vod_observation.control_age_ms;
    rows.push(["Control observation",age==null?"unobserved":`${Math.round(age/1000)} s ago`]);
  }
  const target=session.vod_observation?.display_target;
  if(target){
    rows.push(["Processed display target",`${target.reported_peak_nits==null?"peak unknown":`${target.reported_peak_nits} nits reported`} · ${target.peak_source||"source unknown"} · ${target.bucket_nits==null?"master grade":`${target.bucket_nits}-nit bucket`}`]);
    rows.push(["Processed rendering",`${target.live_rendering?"live rendering · no retained bucket cache":"retained output"} · ${target.note}`]);
  }
  if(session.render_state) rows.push(["Render state",String(session.render_state).replace(/_/g," ")]);
  if(typeof session.recent_speed==="number") rows.push(["Encode speed",`${session.recent_speed.toFixed(2)}×`]);
  else if(typeof session.speed==="number") rows.push(["Encode speed",`${session.speed.toFixed(2)}× (avg)`]);
  if(Number.isSafeInteger(session.producer_attempt)) rows.push(["Producer attempt",String(session.producer_attempt)]);
  if(session.producer_state) rows.push(["Producer",String(session.producer_state).replace(/_/g," ")]);
  if(session.playlist_ready===true) rows.push(["Playlist","ready"]);
  else if(session.playlist_ready===false) rows.push(["Playlist","waiting"]);
  if(session.playlist_shape) rows.push(["Playlist shape",session.playlist_shape]);
  if(Number.isSafeInteger(session.playlist_target_ms)) rows.push(["Playlist target",`${session.playlist_target_ms} ms`]);
  if(Number.isSafeInteger(session.produced_end_ms)) rows.push(["Produced end",`${session.produced_end_ms} ms`]);
  if(Number.isSafeInteger(session.served_end_ms)) rows.push(["Served end",`${session.served_end_ms} ms`]);
  if(Number.isSafeInteger(session.staged_bytes)&&session.staged_bytes>0) rows.push(["Staged bytes",fmtBytes(session.staged_bytes)]);
  if(Number.isSafeInteger(session.served_revision)) rows.push(["Served revision",String(session.served_revision)]);
  if(Number.isSafeInteger(session.next_publication_in_ms)) rows.push(["Next publication",`${session.next_publication_in_ms} ms`]);
  if(Number.isSafeInteger(session.publication_deadline_remaining_ms)) rows.push(["Publication deadline",`${session.publication_deadline_remaining_ms} ms`]);
  if(Number.isSafeInteger(session.pause_grace_remaining_ms)) rows.push(["Pause grace",`${Math.round(session.pause_grace_remaining_ms/1000)} s`]);
  if(session.retirement_reason) rows.push(["Retirement",String(session.retirement_reason).replace(/_/g," ")]);
  if(session.maintenance_state) rows.push(["Maintenance",String(session.maintenance_state).replace(/_/g," ")]);
  if(session.rate_estimate_source) rows.push(["Rate source",String(session.rate_estimate_source).replace(/_/g," ")]);
  if(session.presentation!=="vod"&&Number.isSafeInteger(session.advertised_bytes)) rows.push(["Advertised bytes",fmtBytes(session.advertised_bytes)]);
  if(Number.isSafeInteger(session.grace_bytes)&&session.grace_bytes>0) rows.push(["Grace bytes",fmtBytes(session.grace_bytes)]);
  if(session.presentation!=="vod"&&Number.isSafeInteger(session.live_bytes)) rows.push(["Live scratch",Number.isSafeInteger(session.reserved_bytes)
    ?`${fmtBytes(session.live_bytes)} of ${fmtBytes(session.reserved_bytes)}`:fmtBytes(session.live_bytes)]);
  if(Number.isSafeInteger(session.published_segment)) rows.push(["Published segment",String(session.published_segment)]);
  if(Number.isSafeInteger(session.next_media_sequence)) rows.push(["Next sequence",String(session.next_media_sequence)]);
  if(Number.isSafeInteger(session.fetched_segment)) rows.push(["Fetched segment",String(session.fetched_segment)]);
  if(Number.isSafeInteger(session.pending_fetched_segment)) rows.push(["Fetched timing pending",String(session.pending_fetched_segment)]);
  if(Number.isSafeInteger(session.ahead_bytes)&&session.ahead_bytes>0) rows.push(["Ahead bytes",fmtBytes(session.ahead_bytes)]);
  if(session.last_request) rows.push(["Last request",session.last_request]);
  if(session.readrate) rows.push(["Pacing",`${Number(session.readrate).toFixed(2)}×`]);
  return rows;
}
// A recording's state as Activity and Recordings show it: a capture's own
// state is trusted only while the shared DVR overview it came from is fresh.
function dvrRowPresentation(row){
  const observation=row.observation;
  const clientAge=DVR_SHARED.receivedAt?Math.max(0,performance.now()-DVR_SHARED.receivedAt):0;
  const fresh=!DVR_SHARED.error&&dvrOverviewFresh(DVR_SHARED.overview,DVR_SHARED.receivedAt)
    &&(!observation||Number(observation.observation_age_ms||0)+clientAge<=20000);
  const label=row.stop_requested_at_ms?"Stop requested":!fresh?"Status unavailable":row.display_state||"Status unavailable";
  const tone=label==="Recording"?"recording":["Reconnecting","Starting","Waiting to start","No tuner"].includes(label)?"warning":"";
  const bytes=row.total_bytes_written!=null?`${fmtBytes(row.total_bytes_written)||"0 B"} written`
    :row.last_confirmed_bytes!=null?`${fmtBytes(row.last_confirmed_bytes)||"0 B"} written this attempt`:"No confirmed bytes";
  return {label,tone,fresh,bytes,detail:!fresh?"Waiting for a fresh update from the recorder.":row.display_detail||""};
}
function dvrStatusMarkup(label,tone=""){
  return `<span class="dvr-status ${tone}">${esc(label)}</span>`;
}
function dvrProgressMarkup(row){
  const now=liveTvNowSeconds(),duration=Math.max(1,row.capture_end-row.capture_start);
  const elapsed=Math.max(0,Math.min(duration,now-row.capture_start));
  const percent=Math.round(elapsed/duration*100);
  return `<div class="dvr-progress"><div class="dvr-progress-label"><span>Capture window · ${percent}% elapsed</span><span>${now<row.capture_start?`Starts ${esc(liveTvClock(row.capture_start))}`:`Ends ${esc(liveTvClock(row.capture_end))}`}</span></div><div class="dvr-progress-track" role="meter" aria-label="Capture window elapsed; not saved video duration" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${percent}"><i style="width:${percent}%"></i></div></div>`;
}
function dvrRestoreUi(main,saved){
  for(const key of saved.open){const el=main.querySelector(`[data-dvr-disclosure="${CSS.escape(key)}"]`);if(el)el.open=true;}
  const target=saved.key&&main.querySelector(`[data-dvr-focus="${CSS.escape(saved.key)}"]`)
    ||saved.row&&main.querySelector(`[data-recording-id="${CSS.escape(saved.row)}"] .dvr-row-button`);
  if(target)target.focus({preventScroll:true});
}
function dvrRememberUi(main){
  const active=document.activeElement,card=active&&active.closest&&active.closest("[data-recording-id]");
  return {open:[...main.querySelectorAll("[data-dvr-disclosure][open]")].map(el=>el.dataset.dvrDisclosure),
    key:active&&active.dataset&&active.dataset.dvrFocus,row:card&&card.dataset.recordingId};
}
async function loadDvrRecent(generation){
  if(ACTIVITY_DVR.recentBusy||Date.now()-(ACTIVITY_DVR.recentAt||0)<30000)return;
  ACTIVITY_DVR.recentBusy=true;const scope=TOKEN;
  try{
    const [saved,attention]=await Promise.all([api("/dvr/recordings?state=done,partial,failed,missed&limit=4"),api("/dvr/attention?limit=3")]);
    if(scope!==TOKEN)return;
    ACTIVITY_DVR.recent=dvrRecordingsPage(saved).rows;ACTIVITY_DVR.attention=attention.rows||[];
    ACTIVITY_DVR.recentError=null;ACTIVITY_DVR.recentAt=Date.now();
  }catch(e){if(scope===TOKEN){ACTIVITY_DVR.recentError=e.message;ACTIVITY_DVR.recentAt=Date.now();}}
  finally{ACTIVITY_DVR.recentBusy=false;if(scope===TOKEN&&generation===PAGE_RENDER_GENERATION&&location.hash==="#/activity")paintDvrHost();}
}