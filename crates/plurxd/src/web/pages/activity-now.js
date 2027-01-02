"use strict";
// ---- Activity › Now -------------------------------------------------------
// Top to bottom: what needs you, who is being served, what is recording, what
// the server is working on (running items only, grouped by purpose, idle groups
// on one line), and what just finished. Each fact appears once.
const ACTIVITY_GROUPS=[
  ["library","Library"],["analysis","Analysis"],["dv","Dolby Vision"],["prep","Preparing for playback"],["subtitles","Subtitles"],["housekeeping","Housekeeping"],
];
function activityGroupLabel(id){return (ACTIVITY_GROUPS.find(g=>g[0]===id)||[id,id])[1];}

function activityStripHtml(d){
  const w=activityWatchers(d),rec=ACTIVITY_DVR.rows||[],o=ACTIVITY_DATA.overview;
  const titles=new Set(w.filter(x=>!x.live).map(x=>x.de.shared?`shared:${x.de.shared.viewer}:${x.de.shared.item_id||x.de.shared.title}`:x.key)).size,live=w.filter(x=>x.live).length;
  const reconnecting=rec.filter(r=>dvrRowPresentation(r).tone==="warning").length;
  const {pending:attn,seen}=activityAttentionState(d);
  const newest=attn.reduce((n,a)=>Math.max(n,a.at||0),0);
  const running=o?o.groups.reduce((n,g)=>n+g.running,0):null,queued=o?o.groups.reduce((n,g)=>n+g.queued,0):null,blocked=o?o.groups.reduce((n,g)=>n+g.blocked,0):0;
  const clustered=activityClustered(d),ids=activityNodeIds(d),missing=activityNodeFailures(d);
  const cell=(k,v,s)=>`<div><div class="act-k">${esc(k)}</div><div class="v">${v}</div><div class="s">${esc(s)}</div></div>`;
  const nextRec=DVR_SHARED.overview&&DVR_SHARED.overview.next,recUnknown=activityDvrUnknown();
  return `<div class="act-strip" data-key="strip">
    ${cell("Watching",String(activityViewerCount(w)),w.length?[titles?actPlural(titles,"title"):"",live?actPlural(live,"live channel"):"",activitySharesLabel(w)].filter(Boolean).join(" · "):"nobody right now")}
    ${cell("Recording",recUnknown&&!rec.length?"—":String(rec.length),recUnknown?"status unavailable":rec.length?(reconnecting?`${reconnecting} reconnecting`:"all writing"):(nextRec?`next at ${liveTvClock(nextRec.capture_start||nextRec.airing_start)}`:"nothing now"))}
    ${cell("Background work",running==null?"—":running?`${running} <span class="s">running</span>`:(queued?"0 <span class=\"s\">running</span>":"Idle"),running==null?(ACTIVITY_DATA.overviewError?"unknown: "+ACTIVITY_DATA.overviewError:activityAdmin()?"reading the queue…":"—"):`${actNum(queued)} queued${blocked?` · ${blocked} blocked`:""}`)}
    ${cell("Needs attention",attn.length?`<span class="act-dot warn"></span>${attn.length}`:seen?'<button class="act-restore" type="button" onclick="activityAcknowledge(null)">Restore acknowledged</button>':`<span class="act-dot good"></span>Nothing`,attn.length?(newest?`newest ${actAgo(newest)}`:"see below"):seen?`${seen} acknowledged`:"all clear")}
    ${clustered?cell("Nodes",`<span class="act-dot ${missing.length?"warn":"good"}"></span>${ids.length-missing.length} of ${ids.length}`,missing.length?`${missing.map(n=>activityNodeName(n.node_id)||"directory").join(", ")} did not answer`:`all answered${d.leader_node_id?` · leader ${activityNodeName(d.leader_node_id)}`:""}`):""}
  </div>`;
}
// Only administrators can read the queue here, so for a member, as after a
// failed read, "nothing found" is not "Idle".
function activityPaintPill(){
  const s=ACTIVITY_DATA;if(!s.detail)return;
  paintActivity(activityPillSummary(),!!(ACTIVITY_DVR.error||s.detailError||!s.overview||s.overviewError));
}
// The header pill while Activity is open: the same rows the global poll paints
// from /activity, built from this page's richer read so the two never disagree.
function activityPillSummary(){
  const d=ACTIVITY_DATA.detail||{},o=ACTIVITY_DATA.overview,acts=[];
  const missing=activityNodeFailures(d);
  if(missing.length)acts.push({kind:"cluster_degraded",label:"Activity incomplete",detail:`${missing.length} cluster ${missing.length===1?"node":"nodes"} did not answer`});
  // In the server's order (channel, then title), so the pill does not swap
  // which capture it names when the reader opens Activity.
  const captures=(ACTIVITY_DVR.rows||[]).slice().sort((a,b)=>{const k=r=>[String(r.guide_number),String(r.title)],[x,y]=[k(a),k(b)];return x[0]<y[0]?-1:x[0]>y[0]?1:x[1]<y[1]?-1:x[1]>y[1]?1:0;});
  for(const row of captures){
    const now=liveTvNowSeconds();
    acts.push({kind:"record",label:`Recording ${row.title}`,detail:PlurxLiveTv.dvrRecordingDetail(row,now),percent:Math.round(PlurxLiveTv.dvrCaptureProgress(row,now)*100)});
  }
  for(const scan of activityNodeWork(d,"scans")){
    if(!scan.status?.running)continue;
    const phase=scan.status.phase;
    acts.push({kind:"scan",label:phase==="queued"?"Library work queued":phase==="enriching"?"Fetching metadata":"Scanning library",detail:scan.library});
  }
  const w=activityWatchers(d,true).length;
  if(w)acts.push({kind:"stream",count:w,label:`${w} active stream${w===1?"":"s"}`});
  const j=o&&Array.isArray(o.groups)?o.groups.reduce((n,g)=>n+(Number(g.running)||0),0):0;
  if(j)acts.push({kind:"background_jobs",count:j,label:`${j} background job${j===1?"":"s"} running`});
  for(const p of activityNodeWork(d,"producing"))acts.push({kind:"produce",label:"Pre-transcoding",detail:p.title});
  const offline=activityNodeWork(d,"offline").length;
  if(offline)acts.push({kind:"offline_send",count:offline,label:`${offline} offline download${offline===1?"":"s"}`});
  if(d.trakt&&d.trakt.syncing)acts.push({kind:"trakt",label:"Syncing Trakt"});
  return acts;
}

// ---- viewers -----------------------------------------------------------------
// One row per viewer. Shared-library and Dolby Vision processing are facts on
// the viewer's row, not sections of their own.
function activityWatchers(d,everyNode=false){
  const sessions=Object.fromEntries((d.sessions||[]).map(se=>[se.id,se]));
  const sourceRows=Array.isArray(d.source_processed)?d.source_processed:[];
  const out=(d.deliveries||[]).map(de=>{
    const source=sourceRows.find(row=>row.session_id&&row.session_id===de.session_id&&(!de.node_id||row.node_id===de.node_id));
    const key=`watch:${de.node_id||""}:${de.session_id||de.request_id||[de.item_id,de.started_unix].join(":")}`;
    // The server's own facts about a shared stream already include its upgrade.
    if(de.shared)return {key:`watch:shared:${de.shared.stop_id}`,de,session:sessions[de.session_id]||null};
    return {key,de:source?{...de,title:source.title||de.title,user:source.viewer||de.user,source_processed:source}:de,session:sessions[de.session_id]||null};
  });
  for(const row of sourceRows)if(!out.some(x=>[x.de.source_processed,x.de.shared].some(s=>s&&s.stop_id===row.stop_id)))
    out.push({key:`watch:src:${row.stop_id}`,de:{title:row.title||"Shared title",user:row.viewer,node_id:row.node_id,started_unix:row.started_unix,source_processed:row,method:"hls-copy"},session:null});
  for(const row of (Array.isArray(d.receiver_processed)?d.receiver_processed:[]))
    out.push({key:`watch:rcv:${row.stop_id}`,de:{title:row.title,user:row.viewer,node_id:row.receiver_node_id,receiver_processed:row,method:"hls-copy"},session:null});
  for(const [i,row] of (d.live_tv||[]).entries())
    out.push({key:`watch:live:${row.owner_node_id||""}:${row.session_id||row.id||i}`,live:row});
  return out.filter(x=>everyNode||activityInScope(x.live?x.live.owner_node_id:(x.de.worker_node_id||x.de.node_id)));
}
// How many of these viewers are on another server, reached through a share.
function activitySharedViewers(watchers){
  return new Set(watchers.filter(x=>x.de&&x.de.shared).map(x=>JSON.stringify([x.de.shared.recipient_name,x.de.shared.viewer,x.de.file_id||x.de.shared.item_id||x.de.shared.title]))).size;
}
function activityViewerCount(watchers){
  return watchers.filter(x=>!x.de?.shared).length+activitySharedViewers(watchers);
}
function activitySharesLabel(watchers){
  const n=activitySharedViewers(watchers);
  return n?`${n}/8 shared slots`:"";
}
function activityWatchRow(x,d){
  const admin=activityAdmin(),names=activityNames();
  if(x.live){
    const r=x.live,node=r.owner_node_id;
    const stop=admin&&r.stop_id?`<button class="danger"${activityBusy(`stop:live:${r.stop_id}`)} onclick='activityStopStream(${esc(JSON.stringify(node||""))},"live",${esc(JSON.stringify(String(r.stop_id)))},${esc(JSON.stringify(r.channel_name||"this channel"))})'>Stop</button>`:"";
    return actRow({key:x.key,icon:"tv",t:[[r.channel_number,r.channel_name].filter(Boolean).join(" "),r.programme_title].filter(Boolean).join(" · ")||"Live television",d:[r.user,r.client,"Live TV"].filter(Boolean).join(" · "),
      mid:`<div class="d">Watching for ${esc(actSpan((r.age_seconds||0)*1000))}${r.output_height?` · ${esc(r.output_height)}p`:""}</div>`,
      where:actNode(activityNodeName(node),`Live · ${r.encoder||"encoder unknown"}`),state:actState(r.state&&/fail|error/.test(r.state)?"bad":"good",r.state==="active"||!r.state?"Playing":String(r.state).replace(/_/g," ")),acts:stop,
      det:()=>actBox(actFacts([["Viewer",esc([r.user,r.client].filter(Boolean).join(" · ")||"Unavailable")],["How",esc(`Live TV${r.encoder?`, ${r.encoder}`:""}${r.output_height?` to ${r.output_height}p`:""}`)],["Channel",esc([r.channel_number,r.channel_name].filter(Boolean).join(" · "))],["Started",esc(actAgo(Date.now()-(r.age_seconds||0)*1000))],["Using",esc([r.tuner?`tuner ${r.tuner}`:"",r.pid?`ffmpeg pid ${r.pid}`:""].filter(Boolean).join(" · ")||"—")]])
        +actFoot(r.shared_with_recording?"Shares its tuner with a recording.":"",`${stop.replace(">Stop<",">Stop<")}<a class="ghost sm" href="#/live-tv">Open Live TV →</a>`)),
    });
  }
  const de=x.de,se=activityObservedVodSession(x.session||(de.presentation==="vod"?{presentation:"vod",vod_observation:de.vod_observation}:null));
  const state=activityStreamState(se),route=activityRoute(de);
  const worker=route?route.worker:(de.node_id||de.source_processed?.node_id);
  const meters=activityStreamMeters(de,se).filter(m=>["Position","Server ahead","Client runway","Delivery rate"].includes(m.k)).map(m=>[m.k==="Delivery rate"?"Rate":m.k,m.v,m.tone]);
  // Direct and remux plays carry the player's last reported position (the
  // server sends it only while that report is under a minute old).
  if(!meters.some(m=>m[0]==="Position")&&Number.isSafeInteger(de.position_ms))meters.unshift(["Position",clockFromSec(de.position_ms/1000)]);
  const proc=(se&&se.vod_observation&&se.vod_observation.processing)||(de.vod_observation&&de.vod_observation.processing);
  const shared=de.shared,title=(shared?shared.title:de.title)||"Untitled stream";
  const sub=shared?[`${shared.recipient_name} · viewer ${shared.viewer}`,activityProcessedLabel(shared.upgrade&&{reason:shared.upgrade}),proc?proc.delivered:""].filter(Boolean).join(" · "):[de.user||"Viewer unavailable",de.client,de.source_processed?`shared from ${de.source_processed.grant||"another library"}`:"",de.receiver_processed?`from ${de.receiver_processed.source_name}`:"",activityProcessedLabel(de.source_processed||de.receiver_processed),proc?proc.delivered:""].filter(Boolean).join(" · ");
  const height=se&&se.target_height||de.target_height,encoder=se&&se.encoder||de.encoder;
  const how=[activityMethodLabel(de.method,encoder),height?`${height}p`:""].filter(Boolean).join(" · ");
  const tone=!state?"good":state.cls==="bad"?"bad":["hold","wait","idle"].includes(state.cls)?"warn":"good";
  const label=!state?"Playing":state.cls==="active"?"Playing":state.label+(state.why?` · ${state.why}`:"");
  // Each kind is stopped by the id its owner hands out: a shared stream by its
  // processed-session stop id, an HLS session by its id, a direct or remux play
  // by the one-way stop id on its delivery row.
  const {kind,id:stopId,node:stopNode}=activityStopHandle(de,worker);
  const stop=admin&&stopId?`<button class="danger"${activityBusy(`stop:${kind}:${stopId}`)} onclick='activityStopStream(${esc(JSON.stringify(stopNode))},${esc(JSON.stringify(kind))},${esc(JSON.stringify(String(stopId)))},${esc(JSON.stringify(title))})'>Stop</button>`:"";
  return actRow({key:x.key,icon:"play",t:title,...(shared?{dHtml:`<span class="act-st">Shared</span> ${esc(sub)}`}:{d:sub}),mid:meters.length?actMeters(meters):`<div class="d">${esc(shared?"Position not reported":how)}</div>`,
    where:actNode(activityNodeName(worker),route&&route.ingressKnown&&route.ingress!==route.worker?`${how} · via ${activityNodeName(route.ingress)}`:how),
    // The server says when a shared stream it sees only as requests went quiet.
    state:shared&&!shared.open?actState("warn",`Idle ${Math.max(1,Math.round((de.idle_seconds||0)/60))} min`):actState(tone,label),acts:stop,det:()=>activityStreamDetailHtml(de,se,stop,names)});
}
function activityStreamDetailHtml(de,se,stop,names){
  const proc=(se&&se.vod_observation&&se.vod_observation.processing)||(de.vod_observation&&de.vod_observation.processing);
  const encoder=se&&se.encoder||de.encoder,height=se&&se.target_height||de.target_height;
  const how=[activityMethodLabel(de.method,encoder),height?`to ${height}p`:"",proc?`${proc.delivered} · ${proc.work}${proc.fel_composed?" · FEL composed":""}`:""].filter(Boolean).join(", ");
  const shared=de.shared;
  const why=proc?proc.reason:shared&&shared.upgrade?shared.upgrade:de.source_processed?de.source_processed.reason:de.receiver_processed?de.receiver_processed.reason:de.why||({direct:"The device plays this file as it is",remux:"The container changes; the streams play as they are","hls-copy":"The streams play as they are, delivered as HLS",transcode:"The device can’t play the original at this bitrate"})[de.method]||"—";
  const start=ACTIVITY_DATA.starts&&(ACTIVITY_DATA.starts.rows||[]).find(r=>r.session_id&&r.session_id===de.session_id);
  const started=`${de.started_unix?esc(new Date(de.started_unix*1000).toLocaleTimeString([], {hour:"numeric",minute:"2-digit"})):"—"}${start&&start.ttff_ms!=null?` · <a href="#/activity" onclick="ACTIVITY_UI.open.add('start:${esc(start.attempt)}');activitySetTab('starts');return false">first frame in ${esc(activityStartsMs(start.ttff_ms))} →</a>`:""}`;
  const using=[se&&se.pid?`ffmpeg pid ${se.pid}`:"",encoder&&encoder!=="cached"&&de.method==="transcode"?`${encoder} encoder`:"",de.method==="direct"?"No encoder":""].filter(Boolean).join(" · ")||"—";
  const rcv=de.receiver_processed;
  const facts=actFacts([...(shared?[["Shared with",esc(shared.recipient_name)],["Viewer",esc(shared.viewer)],...(shared.library?[["Library",esc(shared.library)]]:[])]:[["Viewer",esc([de.user,de.client].filter(Boolean).join(" · ")||"Unavailable")]]),["How",esc(how||"—")],["Why",esc(why)],["Started",started],...(shared&&using==="—"?[]:[["Using",esc(using)]]),
    ...(rcv?[["Source",esc(`${rcv.source_name||"Shared library"}${rcv.source_server_id?` (${activityNodeName(rcv.source_server_id)||rcv.source_server_id})`:""}`)]]:[])]);
  const details=activityStreamDetails(se);
  const pick=label=>{const r=details.find(([k])=>k===label);return r?esc(r[1]):"—";};
  const meters=activityStreamMeters(de,se),dw=meters.find(m=>m.k==="Demand window");
  const delivery=se&&se.presentation!==undefined||se&&se.lease_mode?actSection("Delivery",activityStreamState(se)?activityStreamState(se).label.toLowerCase():"",[["Demand window","22%"],["Suspends","10%","mono"],["Encode speed","12%","mono"],["Lease","20%"],["Producer","18%"],["Published segment","18%","mono"]],
    [[dw?actPbar(dw.bar==null?0:dw.bar*100,`${dw.v}${dw.of?` ${dw.of}`:""}`):"—",esc(String(se.suspend_count||0)),pick("Encode speed"),pick("Lease"),[se.producer_attempt!=null?`attempt ${se.producer_attempt}`:"",se.producer_state?String(se.producer_state).replace(/_/g," "):"",se.suspended&&se.hold_reason?`held (${se.hold_reason})`:""].filter(Boolean).map(esc).join(" · ")||"—",se.published_segment!=null?esc(`${se.published_segment}${se.next_media_sequence!=null?` · next ${se.next_media_sequence}`:""}`):"—"]],""):"";
  const route=activityRoute(de),relayed=route&&route.ingressKnown&&route.ingress!==route.worker;
  // The path, the nodes the coordinator asked on the way (each with its own
  // answer), and where quality and seek requests go when the stream is relayed.
  const path=route&&(!shared||relayed)?actSection("Cluster path",activityViaLabel(route,names),[["Viewer’s node","25%"],["Worker","25%"],["Why this worker","50%"]],[[esc(route.ingressKnown?activityNodeName(route.ingress):"—"),esc(activityNodeName(route.worker)),esc(activityWhyWorker(route,names)||"First node asked took it")]],"")
    +(relayed?`<div class="act-pad muted" data-key="control">Control: quality and seek requests relay ${esc(activityNodeName(route.ingress))} → ${esc(activityNodeName(route.worker))}.</div>`:"")
    +((route.attempts||[]).length?actSection("Placement","asked in order",[["When","14%","mono"],["Asked","26%"],["Answer","60%"]],route.attempts.map(a=>[esc(a.unix?actClock(a.unix*1000):"—"),esc(activityNodeName(a.node_id)),esc(`${activityPlacementOutcome(a.outcome)}${a.detail?`, ${a.detail}`:""}`)]),""):""):"";
  const techKey="tech:"+(de.node_id||"")+":"+(de.session_id||de.request_id||de.title||"");
  // Open/closed is view state like a row's: kept in ACTIVITY_UI, so a refresh or a tab switch never closes it.
  const tech=details.length?`<details class="act-techd" data-detail-key="${esc(techKey)}"${activityIsOpen(techKey)?" open":""} ontoggle='activityDetailToggle(this)'><summary class="act-pad" style="display:block">Technical details</summary><div class="act-tech">${details.map(([k,v])=>`<div><b>${esc(k)}</b>${esc(v)}</div>`).join("")}</div></details>`:"";
  const note=shared&&!se&&!de.vod_observation?"The other server does not report the viewer’s position or device."
    :!se&&(de.method==="direct"||de.method==="remux")?"Direct play has no server session, so there are no delivery numbers to show."
    :se&&se.suspended&&se.hold_reason==="time"?`Holding is normal: the server has produced as far ahead as it is allowed to${se.resume_below_seconds!=null?` and resumes below ${se.resume_below_seconds} s`:""}.`:"";
  return actBox(facts+delivery+path+tech+actFoot(note,`${stop.replace(">Stop<",">Stop playback<")}${de.item_id?`<a class="ghost sm" href="#/item/${esc(de.item_id)}">Open title →</a>`:""}`));
}

// Shared processed work is always an upgrade made on the source; the server's
// reason says which ("Processed Dolby Vision upgrade …").
function activityProcessedLabel(row){
  if(!row)return "";
  return /dolby vision/i.test(String(row.reason||""))?"Dolby Vision upgrade":"Processed upgrade";
}
// Stop pass and Skip this title both go to the node that runs the pass, which
// the server signs and forwards when it is not the node serving this page.
function activityProducerActs(p,inDetail){
  const node=String(p.node_id||""),arg=esc(JSON.stringify(node));
  const skip=`<button${activityBusy("producer-skip:"+node)} onclick='activitySkipProducer(${arg})'>Skip this title</button>`;
  const stop=`<button${activityBusy("producer:"+node)} onclick='activityStopProducer(${arg})'>Stop pass</button>`;
  return inDetail?stop+skip:stop;
}
// How to stop a delivery row: a shared stream by its processed-session id on
// the worker, anything else by the stop handle the server put on the row
// (stop_kind and stop_id), sent to the node that serves it.
/** @returns {{kind:string,id:string,node:string}} */
function activityStopHandle(de,worker){
  const shared=de.source_processed?.stop_id||de.receiver_processed?.stop_id;
  if(shared)return {kind:"shared",id:String(shared),node:String(worker||de.node_id||"")};
  return {kind:String(de.stop_kind||""),id:de.stop_kind&&de.stop_id?String(de.stop_id):"",node:String(de.node_id||"")};
}

// ---- recordings -----------------------------------------------------------------
// Unknown, never "nothing now": the overview errored, is missing, or is too old
// to trust. The reason, or "" when the recorder's status is current.
function activityDvrUnknown(){
  if(!ACTIVITY_DVR.loaded)return "";
  if(ACTIVITY_DVR.error)return ACTIVITY_DVR.error;
  const ov=DVR_SHARED.overview;
  if(!ov)return "the recorder has not reported";
  return dvrOverviewFresh(ov,DVR_SHARED.receivedAt)?"":ov.availability==="unavailable"?"the recorder did not answer":"waiting for a fresh update from the recorder";
}
function activityRecRow(row){
  const p=dvrRowPresentation(row),id=row.recording_id||row.id,admin=activityAdmin();
  const now=liveTvNowSeconds(),dur=Math.max(1,row.capture_end-row.capture_start),pct=Math.round(Math.max(0,Math.min(dur,now-row.capture_start))/dur*100);
  const stop=row.can_stop&&!row.stop_requested_at_ms?`<button class="danger" onclick='activityStopRecording(${esc(JSON.stringify(id))},${esc(JSON.stringify(row.title))})'>Stop…</button>`:"";
  const tone=p.label==="Recording"?"bad":p.tone==="warning"?"warn":"";
  const owner=row.observation&&row.observation.owner_node_id;
  return actRow({key:"rec:"+id,icon:"rec",t:row.title,d:`${[row.episode_title,[row.guide_number,row.channel_name].filter(Boolean).join(" ")].filter(Boolean).join(" · ")} · ${liveTvClock(row.airing_start)}–${liveTvClock(row.airing_end)}`,
    mid:actProgress(pct,`${pct}% of the capture window${row.gap_s>0?` · ${actSpan(row.gap_s*1000)} missed`:""} · ${p.bytes}`,"rec"),where:actNode(activityNodeName(owner)),state:actState(tone,p.label),acts:stop,
    det:()=>{
      const obs=row.observation||{};
      const facts=[["Channel",esc([row.guide_number,row.channel_name].filter(Boolean).join(" "))],["Airing",esc(`${liveTvClock(row.airing_start)}–${liveTvClock(row.airing_end)}`)],["Capture window",esc(`${liveTvClock(row.capture_start)}–${liveTvClock(row.capture_end)}`)],
        ["Gaps",row.gap_s>0?`<span class="warn">${esc(row.gap_count?`${row.gap_count} · `:"")}${esc(actSpan(row.gap_s*1000))} missed</span>`:"None"],["Last write",esc(p.fresh&&obs.last_write_age_ms!=null?`${Math.round(obs.last_write_age_ms/1000)} s ago`:"—")],["Write rate",esc(p.fresh&&obs.write_bps!=null?fmtMbps(obs.write_bps*8):"—")],["Attempts",esc(String(obs.attempt||row.attempt||1))]];
      if(row.episode_title)facts.unshift(["Episode",esc(row.episode_title)]);
      // The owner's runtime view is for those who may see diagnostics; the age
      // counts the time since this page received it.
      const clientAge=DVR_SHARED.receivedAt?Math.max(0,performance.now()-DVR_SHARED.receivedAt):0;
      const tech=[["Late start",`${row.late_start_s||0} s`],...(row.can_view_diagnostics&&obs.phase?[["Runtime phase",String(obs.phase).replace(/_/g," ")],["Observation age",`${Math.floor((Number(obs.observation_age_ms||0)+clientAge)/1000)} s`]]:[])];
      const ov=DVR_SHARED.overview,shown=(ACTIVITY_DVR.rows||[]).length;
      const more=ov&&ov.active_truncated&&ov.active_total>shown?`<a class="ghost sm" href="#/recordings">${esc(actPlural(ov.active_total-shown,"more active capture"))} →</a>`:"";
      return actBox(actFacts(facts)+activityRecTimelineHtml(id)+activityTechHtml("tech:rec:"+id,tech)
        +actFoot(p.detail||"What was written before each gap is kept.",`${admin?stop.replace(">Stop…<",">Stop recording…<"):""}${more}<a class="ghost sm" href="#/recordings">Open in Recordings →</a>`));
    }});
}
// A recording's timeline, newest first as the server sends it, with the older
// pages a click away.
function activityRecTimelineHtml(id){
  const ev=ACTIVITY_DATA.recEvents.get(String(id));
  const rows=(ev&&ev.rows||[]).map(e=>[esc(actClock(e.occurred_at_ms)),esc(dvrEventLabel(e.kind)),esc(e.reason_code?e.reason_code.replace(/_/g," "):"")]);
  const older=ev&&ev.next?`<button class="quiet"${ev.busy?" disabled":""} onclick='activityRecOlder(${esc(JSON.stringify(String(id)))})'>Load older events</button>`:"";
  return actSection("Timeline",ev?`${actPlural(rows.length,"event")}${ev.next?" so far":""}`:"loading…",[["When","12%","mono"],["Event","22%"],["Detail","66%"]],rows,ev&&ev.error?ev.error:"No events collected yet.")
    +(older?`<div class="act-pad" data-key="older:${esc(id)}">${older}</div>`:"");
}
// Technical details as a disclosure whose open state is view state.
function activityTechHtml(key,pairs){
  if(!pairs.length)return "";
  return `<details class="act-techd" data-detail-key="${esc(key)}"${activityIsOpen(key)?" open":""} ontoggle='activityDetailToggle(this)'><summary class="act-pad" style="display:block">Technical details</summary><div class="act-tech">${pairs.map(([k,v])=>`<div><b>${esc(k)}</b>${esc(v)}</div>`).join("")}</div></details>`;
}
// A recording that just finished opens in place for its timeline and what can
// be done with it now: play it, mark it reviewed when it needs review, delete it.
function activityRecDoneRow(r){
  const attention=(ACTIVITY_DVR.attention||[]).find(raw=>raw.recording&&raw.recording.id===r.id);
  const through=attention&&attention.latest_attention_sequence!=null?attention.latest_attention_sequence:0;
  const title=esc(JSON.stringify(r.title||"this recording")),rid=esc(JSON.stringify(r.id));
  const acts=[r.item_id&&r.file_id?`<a class="act-btn" href="#/item/${esc(r.item_id)}">Play</a>`:"",attention?`<button onclick='reviewDvrRecording(${Number(through)||0},${rid})'>Mark reviewed</button>`:"",["done","partial"].includes(r.state)?`<button class="danger" onclick='liveTvDeleteRecording(${rid},${title})'>Delete…</button>`:""].join("");
  const missed=r.gap_s>0?`saved, ${actSpan(r.gap_s*1000)} missed`:r.late_start_s>0?`saved, started ${actSpan(r.late_start_s*1000)} late`:"saved, no gaps";
  return actRow({key:"recdone:"+r.id,icon:"done",t:r.title,d:`Recording · ${[r.guide_number,r.channel_name].filter(Boolean).join(" ")||"Live TV"} · ${missed}`,mid:`<div class="d">${esc([r.airing_end>r.airing_start?actSpan((r.airing_end-r.airing_start)*1000):"",fmtBytes(r.bytes)||""].filter(Boolean).join(" · "))}</div>`,where:"",state:`<span class="muted" style="font-size:12.5px">${esc(actAgo(r.airing_end*1000))}</span>`,
    det:()=>actBox(actFacts([["Channel",esc([r.guide_number,r.channel_name].filter(Boolean).join(" ")||"Live TV")],["Airing",esc(`${liveTvClock(r.airing_start)}–${liveTvClock(r.airing_end)}`)],["Saved",esc(dvrSavedLabel(r))],["Gaps",r.gap_s>0?`<span class="warn">${esc(actSpan(r.gap_s*1000))} missed</span>`:"None"],["Late start",esc(r.late_start_s?actSpan(r.late_start_s*1000):"None")]])
      +activityRecTimelineHtml(r.id)+actFoot(r.state_reason||"",`${acts}<a class="ghost sm" href="#/recordings">Open in Recordings →</a>`))});
}
// ---- needs attention ---------------------------------------------------------------
// One list: what is wrong, where, and one or two actions. Built from every
// source that used to have its own warning box.
// Source-reader leases that expired more than three minutes ago and are still
// in the store: they stopped counting a minute after expiry, so nothing waits
// on them, but the sweep that deletes them every minute is not running. Null
// when there is no fresh observation to judge by.
// True when the server sent an analysis summary without a lease observation:
// the store read behind it failed. A missing summary is not a warning.
function activitySourceUnreported(d){
  const summary=d.analysis;
  return !!summary&&typeof summary==="object"&&(summary.available!==true||!Number.isSafeInteger(summary.now_ms)||summary.now_ms<=0||!Array.isArray(summary.source_io_holders));
}
function activitySourceRecovery(d){
  const summary=d.analysis,observed=summary?.now_ms;
  // The summary is one Store observation. Browser time only bounds its age;
  // lease expiry is evaluated at that observation, never against a peer clock.
  if(summary?.available!==true||!Number.isSafeInteger(observed)||observed<=0||Math.abs(Date.now()-observed)>=30000||!Array.isArray(summary.source_io_holders))return null;
  return summary.source_io_holders.filter(holder=>holder
    &&typeof holder.resource_key==="string"&&(holder.resource_key==="source_io"||holder.resource_key.startsWith("source_io:"))
    &&Number.isSafeInteger(holder.lease_expires_at_ms)&&holder.lease_expires_at_ms>=0
    &&holder.lease_expires_at_ms<=observed-180000);
}
function activityAttentionItems(d){
  /** @type {Array<{key:string,tone:string,t:string,s:string,acts:string,at?:number,revision?:unknown,node?:string,det?:()=>string}>} */
  const items=[];
  const admin=activityAdmin(),o=ACTIVITY_DATA.overview,names=activityNames();
  for(const n of activityNodeFailures(d))items.push({key:"attn:node:"+(n.node_id||"dir"),node:n.node_id||undefined,tone:"bad",t:n.node_id?`${activityNodeName(n.node_id)} did not answer`:"The cluster directory could not be read",s:`${activityNodeStatusText(n.status)}. Streams, recordings and work on ${n.node_id?"it":"other nodes"} may be missing from this page.`,acts:""});
  if(o&&admin){
    const causes=o.causes||[],more=causes.slice(3);
    for(const c of causes.slice(0,3))items.push({key:`attn:cause:${c.group}:${c.code}`,tone:activityCauseTone(c,"bad"),at:c.last_ms,t:`${actNum(c.count)} ${activityGroupLabel(c.group).toLowerCase()} ${c.count===1?"job":"jobs"} ${activityCauseInProgress(c)?"being retried":"failed"}: ${activityCauseTitle(c.code).toLowerCase()}`,s:activityCauseWhere(c),
      acts:activityCauseShowButton(c,"Show them",`attn:cause:${c.group}:${c.code}`)+activityCauseRetryButton(c),
      ...(activityCauseRequestOnly(c)?{det:()=>activityCauseRequestsHtml(c)}:{})});
    // The rest are counted, never dropped: each of their groups lists its own
    // causes in Work.
    if(more.length)items.push({key:"attn:causes-more",revision:more.map(c=>[c.group,c.code,c.last_ms,c.count]),tone:more.every(activityCauseInProgress)?"acc":"bad",t:`And ${actPlural(more.length,"more cause")}`,s:`${actPlural(more.reduce((n,c)=>n+c.count,0),"failed job")}. Work lists every cause by kind of work.`,
      acts:[...new Set(more.map(c=>c.group))].map(g=>`<button onclick='activityShowWork(${esc(JSON.stringify(g))},"failed")'>Show ${esc(activityGroupLabel(g).toLowerCase())}</button>`).join("")});
    // Jobs that wait for one server (they can only run there and it takes no
    // work, or it holds what they copy and cannot be reached) are one thing to
    // know per server, not one per job: nothing can be done with each of them,
    // and they go on when that server is back. The server marks each row it
    // counted (waits_for_node), so the line and the rows it stands for agree.
    // Work lists them one by one.
    const waits=new Map((o.waiting_on_nodes||[]).map(w=>[w.node_id,w]));
    for(const w of waits.values()){const one=w.count===1&&!w.more,name=activityNodeName(w.node_id)||"that server";
      items.push({key:"attn:waits:"+w.node_id,node:w.node_id,tone:"warn",
      t:`${actPlural(w.count,"job")}${w.more?" or more":""} ${one?"waits":"wait"} for ${name}`,
      s:`${w.reason} ${activityWaitsWhy(w,one)}`,
      acts:w.bound?`<button onclick='activityShowNodeQueue(${esc(JSON.stringify(w.node_id))})'>Show them</button>`:`<button onclick='activityShowWork("all","blocked")'>Show them</button>`});}
    for(const j of (o.blocked||[]).filter(j=>!(j.waits_for_node&&waits.has(j.waits_for_node))))items.push({key:"attn:blocked:"+j.id,node:j.refused_by||undefined,tone:"warn",at:j.created_ms,t:`${j.title||activityKindLabel(j.kind)} is blocked${activityOnNode(j.refused_by)}`,s:j.reason||"It can’t start as things are.",
      acts:`${j.library_id!=null?'<a class="act-btn" href="#/settings/libraries">Review library locations</a>':""}${activityRunOnButtons(j)}`});
    // The analysis queue's own verdict, when it says the queue is not producing
    // or is struggling; the counts behind it are on Work › Analysis.
    const said=analysisVerdictSaid(d&&d.analysis);
    if(said&&(d.analysis.health.verdict==="dead"||d.analysis.health.verdict==="degraded"))items.push({key:"attn:analysis-health",revision:[d.analysis.health.verdict,d.analysis.health.last_ready_at_ms],tone:said[0]==="bad"?"bad":"warn",t:said[1],s:said[2],acts:`<button onclick="activityShowWork('analysis','all')">Open Analysis</button>`});
    if(o.overdue_manual)items.push({key:"attn:manual",tone:"warn",t:`${actPlural(o.overdue_manual,"manual library job")} waiting more than 5 minutes`,s:`A request you made has not started. Check ${activityClustered(d)?"the node that should run it":"this server"} and its source readers.`,acts:`<button onclick="activityShowWork('library','queued')">Show them</button>`});
  }
  for(const row of (ACTIVITY_DVR.rows||[])){const p=dvrRowPresentation(row);if(p.tone==="warning")items.push({key:"attn:rec:"+(row.recording_id||row.id),tone:"warn",t:`Recording “${row.title}” is ${p.label.toLowerCase()}`,s:p.detail||"",acts:`<button onclick='activityOpenRow("rec:${esc(row.recording_id||row.id)}")'>Open recording</button>`});}
  for(const raw of (ACTIVITY_DVR.attention||[])){const r=raw.recording||raw;items.push({key:"attn:recdone:"+r.id,revision:raw.latest_attention_sequence,tone:"warn",t:`Recording “${r.title}” ${dvrSavedLabel(r).toLowerCase()}`,s:r.state_reason||"",acts:`<a class="act-btn" href="#/recordings/attention">Review</a>`});}
  // Unknown is said, never shown as "no leases": when the server's own answer
  // carries no lease observation (the store could not be read), source
  // capacity is unknown, as the old page said. Judged from the answer alone,
  // never from this browser's clock.
  if(admin&&activitySourceUnreported(d))items.push({key:"attn:leases-unknown",tone:"warn",t:"Source capacity unknown",s:"The server could not read reader leases from the store, so leases that were not collected cannot be checked.",acts:""});
  if(admin){const holders=activitySourceRecovery(d);if(holders&&holders.length)items.push({key:"attn:leases",revision:holders.map(h=>[h.work_id,h.resource_key,h.lease_expires_at_ms]).sort(),tone:"warn",t:`${actPlural(holders.length,"source lease")} not collected`,s:"They expired more than three minutes ago and stopped counting against source capacity, but the store sweep that deletes them is not running.",
    acts:`<button aria-expanded="${activityIsOpen("attn:leases")}" onclick="activityToggle('attn:leases')">${activityIsOpen("attn:leases")?"Hide them":"Show them"}</button>`,det:()=>activityLeasesHtml(d,holders)});}
  for(const sc of activityNodeWork(d,"scans").filter(sc=>sc.status?.running&&sc.status?.phase==="queued"&&sc.status?.error))
    if(!(o&&(o.blocked||[]).some(j=>j.library_id===sc.library_id)))items.push({key:`attn:scan:${sc.node_id||""}:${sc.library_id}`,node:sc.node_id||undefined,tone:"warn",t:`${sc.library} scan is blocked${activityClustered(d)?` on ${activityNodeName(sc.node_id)||"this node"}`:""}`,s:sc.status.error,acts:admin?'<a class="act-btn" href="#/settings/libraries">Review library locations</a>':""});
  return items.filter(i=>!ACTIVITY_UI.scope||!i.node||i.node===ACTIVITY_UI.scope);
}
function activityRunOnButtons(j){
  const names=activityNames(),others=Object.keys(names).filter(id=>id!==j.refused_by&&id!==j.owner_node_id);
  // A job bound to one server's own copy of the media runs nowhere else, and
  // one that waits for a server is not helped by another running it.
  if(j.node_bound||j.waits_for_node||!activityClustered()||!others.length)return "";
  const best=j.suggested_node&&others.includes(j.suggested_node)?j.suggested_node:null;
  return best?`<button${activityBusy("job:"+j.id)} onclick='activityJobRunOn(${esc(JSON.stringify(j.id))},${esc(JSON.stringify(best))})'>Run on ${esc(nodeLabel(names,best))} now</button>`
    :`<button${activityBusy("job:"+j.id)} onclick='activityChooseNode(${esc(JSON.stringify(j.refused_by||""))},node=>activityJobRunOn(${esc(JSON.stringify(j.id))},node))'>Run on…</button>`;
}
function activityOpenRow(key){ACTIVITY_UI.open.add(key);activityRepaint();const el=document.querySelector(`[data-open-key="${CSS.escape(key)}"]`);if(el)el.scrollIntoView({block:"nearest"});}
// Show a failure cause's jobs: the Work list filtered by the cause's code, with
// a removable chip, kept through refreshes like any other filter.
function activityShowCause(group,code){Object.assign(ACTIVITY_UI.work,{group,state:"failed",q:"",cause:{group,code}});ACTIVITY_DATA.workAt=0;activitySetTab("work");}
function activityShowWork(group,state){Object.assign(ACTIVITY_UI.work,{group,state,q:"",cause:null});ACTIVITY_DATA.workAt=0;activitySetTab("work");}
// Why the jobs of one Needs-attention line wait for their server: they can
// only run there, they copy artwork it holds, or some of each.
function activityWaitsWhy(w,one){
  const only=()=>"can only run on that server",copy=n=>`${n===1?"copies":"copy"} artwork that server holds`;
  if(w.bound&&w.unreachable)return `${actPlural(w.bound,"job")} ${only()}; ${actPlural(w.unreachable,"job")} ${copy(w.unreachable)}.`;
  return `${one?"It":"They"} ${w.unreachable?copy(one?1:2):only()}.`;
}
// The queued work of one server, in Work: the page's scope moves to that server.
function activityShowNodeQueue(node){ACTIVITY_UI.scope=node;Object.assign(ACTIVITY_UI.work,{group:"all",state:"queued",q:"",cause:null,node});ACTIVITY_DATA.workAt=0;activitySetTab("work");}
// Every uncollected lease, each with its job's state, what it reads and how
// long ago it lapsed, at the store's own observation time.
function activityLeasesHtml(d,holders){
  const a=d.analysis||{},roots=a.source_capacity&&a.source_capacity.roots||[],at=a.now_ms;
  const rows=holders.map(h=>[h.origin_job_kind&&h.work_id?`<a href="#/activity" onclick='activityOpenJob(${esc(JSON.stringify(String(h.work_id)))});return false'>${esc(String(h.origin_job_kind).replace(/_/g," "))}</a>`:esc(String(h.kind||"source read").replace(/_/g," ")),
    esc(h.origin_job_state?String(h.origin_job_state).replace(/_/g," "):"no job"),esc(analysisSourceResourceLabel(h.resource_key,roots)),esc(activityNodeName(h.origin_node_id)||"—"),esc(`${actSpan(at-h.lease_expires_at_ms)} ago`)]);
  const [head,cells]=activityClustered(d)?[[["Work","22%"],["Job state","14%"],["Reads","34%"],["Node","14%"],["Lapsed","16%","mono"]],rows]:actOmitColumn([["Work","22%"],["Job state","14%"],["Reads","34%"],["Node","14%"],["Lapsed","16%","mono"]],rows,3);
  return actBox(actSection("Uncollected leases",actPlural(rows.length,"lease"),head,cells,"")
    +actFoot("Nothing waits on them. They stay in the store until its sweep runs again.",""));
}

// When the next scheduled library scan is due: the server starts a library's
// scan once its interval has passed since the last one (schedule.rs `due`),
// so this is the earliest last_scan_at + interval over scheduled libraries.
// Null when no library scans on a schedule or the list has not loaded yet.
let ACTIVITY_LIBS_ASKED=false;
// What idle background work does next, as the renderings word it: "Next
// library check in 38 min · next look for new files to analyze in 12 min."
// The look for new files is this node's own pass, so a cluster leaves it out.
// Its time is the server's, counted from the server's clock (analysis.now_ms)
// so a browser clock that is off does not move it. The pass is stamped only
// when it examined a file, so a time already past promises nothing and is not
// shown.
function activityIdleNext(d){
  const now=Date.now(),parts=[];
  const lib=activityNextLibraryScanMs();
  if(lib!=null)parts.push(lib<=now+60000?"a library check is due now":`next library check in ${actSpan(lib-now)}`);
  const a=!activityClustered(d)&&d&&d.analysis,look=a&&a.discovery?a.discovery.next_ms:null;
  const left=look!=null?look-(a.now_ms??now):null;
  if(left!=null&&left>60000)parts.push(`next look for new files to analyze in ${actSpan(left)}`);
  if(!parts.length)return "";
  const text=parts.join(" · ");
  return ` ${esc(text.charAt(0).toUpperCase()+text.slice(1))}.`;
}
function activityNextLibraryScanMs(){
  if(!LIBS_CACHE){if(!ACTIVITY_LIBS_ASKED){ACTIVITY_LIBS_ASKED=true;libsCached().then(()=>activityRepaint()).catch(()=>{});}return null;}
  let next=null;
  for(const l of Array.isArray(LIBS_CACHE)?LIBS_CACHE:[]){
    const every=Number(l.scan_interval_mins)||0;if(every<=0)continue;
    const at=l.last_scan_at?l.last_scan_at*1000+every*60000:Date.now();
    if(next==null||at<next)next=at;
  }
  return next;
}
// ---- background work ---------------------------------------------------------------
function activityBackgroundHtml(d){
  const o=ACTIVITY_DATA.overview,admin=activityAdmin(),rows=new Map(ACTIVITY_GROUPS.map(([id])=>[id,[]]));
  for(const j of (o&&o.running||[]))if(activityInScope(j.owner_node_id))(rows.get(j.group)||rows.get("housekeeping")).push(activityJobLaneRow(j));
  for(const sc of activityNodeWork(d,"scans").filter(sc=>sc.status?.running&&sc.status?.phase!=="queued"&&activityInScope(sc.node_id)))
    if(!(o&&(o.running||[]).some(j=>j.library_id===sc.library_id)))rows.get("library").push(actRow({fixedKey:`scan:${sc.node_id||""}:${sc.library_id}`,icon:"work",t:`Scanning ${sc.library}`,d:"Library scan",mid:`<div class="d">${esc(statusText(sc.status))}</div>`,where:"",state:actState("acc","Running")}));
  for(const p of activityNodeWork(d,"producing"))if(activityInScope(p.node_id))rows.get("prep").push(actRow({key:"prep:producer:"+(p.node_id||""),icon:"work",t:p.title,d:`Pre-transcode · ${p.reason} · ${p.index} of ${p.total} this pass`,mid:actProgress(p.percent,`${p.percent!=null?p.percent+"% · ":""}gives up the encoder when someone presses play`),where:actNode(activityNodeName(p.node_id||activityLocalNode())),state:actState("acc","Running"),
    acts:admin?activityProducerActs(p,false):"",
    det:()=>actBox(actFacts([["Requested by",esc(`Schedule (${p.reason})`)],["Priority","Background"],["Runs on",esc(activityNodeName(p.node_id||activityLocalNode())||"This server")],["This pass",esc(`${p.index} of ${p.total}`)],["Process",esc(p.pid?`ffmpeg · pid ${p.pid}`:"—")]])+actFoot("Stop pass finishes this title, then stops the pass. Skip abandons this title; the pass moves on to the next.",admin?activityProducerActs(p,true):""))}));
  for(const ow of activityNodeWork(d,"offline"))if(activityInScope(ow.node_id))rows.get("prep").push(activityOfflineRow(ow,admin));
  const counts=g=>o&&o.groups.find(x=>x.id===g);
  const lanes=[],idle=[];
  for(const [id,label] of ACTIVITY_GROUPS){
    const list=rows.get(id),c=counts(id);
    if(!list.length&&!(c&&c.queued)){idle.push(id==="housekeeping"&&c&&c.last_finished_ms?`${label} (ran ${actAgo(c.last_finished_ms)})`:label);continue;}
    const n=[`${Math.max(list.length,Number(c&&c.running)||0)} running`,c&&c.queued?`${actNum(c.queued)} queued`:"",c&&c.blocked?`${c.blocked} blocked`:"",c?activityPaceText(c):"",id==="prep"&&activityNodeWork(d,"offline").length?actPlural(activityNodeWork(d,"offline").length,"download"):""].filter(Boolean).join(" · ");
    // Pause stops a group from starting more work, so it is offered where work is
    // waiting; Resume shows whenever the group is paused or draining. Drain is
    // on the Work tab with the group's other controls.
    const state=activityGroupState(c),arg=esc(JSON.stringify(id));
    const pause=!admin||!c?"":state&&state!=="running"?`<button${activityBusy("state:"+id)} onclick='activitySetGroupState(${arg},"running")'>Resume</button>`:c.queued>0?`<button${activityBusy("state:"+id)} onclick='activitySetGroupState(${arg},"paused")'>Pause</button>`:"";
    // The overview lists a bounded sample of running jobs; the group's count is
    // the whole truth, so the lane says when it shows fewer.
    const shown=(o&&o.running||[]).filter(j=>j.group===id).length,hidden=c&&!ACTIVITY_UI.scope?Math.max(0,(Number(c.running)||0)-shown):0;
    const partial=hidden?`<div class="act-idle" data-key="partial:${id}">${esc(actPlural(hidden,"more job"))} running, not listed here. <a href="#/activity" onclick='activityShowWork(${arg},"running");return false'>Show all running →</a></div>`:"";
    lanes.push(`<div class="act-sub" data-key="sub:${id}">${esc(label)}<span class="n">${esc(n)}${state&&state!=="running"?` · ${esc(state)}`:""}</span><span class="sp"></span>${pause}</div>${list.join("")||(hidden?"":'<div class="act-idle">Nothing running; queued work waits for a free slot.</div>')}${partial}`);
  }
  const t=d.trakt||{};
  const trakt=t.configured&&t.linked?(t.syncing?"":`Trakt (synced ${t.linked.last_sync_at?fmtAgo(t.linked.last_sync_at):"not yet"} as ${t.linked.trakt_username||"?"})`):"";
  if(t.syncing)lanes.push(`<div class="act-sub" data-key="sub:trakt">Trakt<span class="n">syncing</span><span class="sp"></span></div>${actRow({fixedKey:"trakt",icon:"work",t:"Syncing Trakt",d:`as ${t.linked?.trakt_username||"?"}`,mid:'<div class="d">Watched history and ratings</div>',state:actState("acc","Running")})}`);
  if(trakt)idle.push(trakt);
  const o2=ACTIVITY_DATA.overview,running=o2?o2.groups.reduce((n,g)=>n+g.running,0):0,queued=o2?o2.groups.reduce((n,g)=>n+g.queued,0):0;
  const body=lanes.length?lanes.join("")+(idle.length?`<div class="act-idle">Idle: ${esc(idle.join(" · "))}</div>`:""):`<div class="act-idle">${o2?`Nothing running or queued.${activityIdleNext(d)}`:"Reading the queue…"}${idle.length&&!lanes.length&&trakt?` ${esc(trakt)}.`:""}</div>`;
  return actLane("lane:work","Background work",lanes.length?`${running} running · ${actNum(queued)} queued`:"idle",body,admin?`<a href="#/activity" onclick="activitySetTab('work');return false">Open the queue →</a>`:"");
}
function activityOfflineRow(ow,admin){
  const send=ow.kind==="send",pct=send&&ow.bytes_total?Math.round(ow.bytes_sent/ow.bytes_total*100):ow.percent;
  const text=send?`Sending · ${fmtBytes(ow.bytes_sent)||"0 B"}${ow.bytes_total?` of ${fmtBytes(ow.bytes_total)}`:""}`:ow.state==="queued"?"Waiting for the encoder":`${(ow.phase||"preparing").replace(/_/g," ")}${ow.percent!=null?` · ${ow.percent}%`:""}`;
  const stop=admin?`<button${activityBusy("offline:"+ow.id)} onclick='activityStopOffline(${esc(JSON.stringify(ow.node_id||""))},${esc(JSON.stringify(ow.id))})'>Stop</button>`:"";
  return actRow({key:"offline:"+ow.id,icon:"dl",t:ow.title,d:`Offline download · ${ow.user}${ow.device?`’s ${ow.device}`:""} · ${ow.target_height}p`,mid:actProgress(pct,text),where:actNode(activityNodeName(ow.node_id||activityLocalNode())),state:actState("acc",send?"Sending":ow.state==="queued"?"Queued":"Preparing"),acts:stop,
    det:()=>actBox(actFacts([["Requested by",esc(ow.user)],["Priority","Background"],["Runs on",esc(activityNodeName(ow.node_id||activityLocalNode())||"This server")],["Since requested",esc(fmtAgo(ow.started_unix))],["Profile",esc(`${ow.target_height}p`)]])
      +actSection("Stage",send?"sending":ow.state||"",[["Stage","30%"],["Progress","40%","mono"],["Started","30%","mono"]],[[esc(send?"Sending to device":(ow.phase||"preparing").replace(/_/g," ")),esc(text),esc(ow.started_unix?new Date(ow.started_unix*1000).toLocaleTimeString():"—")]],"")+actFoot("",`${stop}${ow.item_id!=null?`<a class="ghost sm" href="#/item/${esc(ow.item_id)}">Open title →</a>`:""}`))});
}

// "Library scan · 3 added, 1 updated, 2,114 unchanged". The server sends `scan`
// only when it covers every scan that succeeded.
function activityFinishedDetail(f){
  const s=f.scan,parts=[s&&f.count===1?"Library scan":activityGroupLabel(f.group)];
  if(f.failed)parts.push(`${f.succeeded} succeeded, ${f.failed} failed`);
  else if(!s)parts.push("all succeeded");
  if(s)parts.push([`${actNum(s.added)} added`,`${actNum(s.updated)} updated`,`${actNum(s.unchanged)} unchanged`,...(s.removed?[`${actNum(s.removed)} removed`]:[])].join(", "));
  return parts.join(" · ");
}
function activityRecentHtml(d){
  const o=ACTIVITY_DATA.overview,rows=[];
  for(const f of (o&&o.finished||[]))rows.push(actRow({fixedKey:`done:${f.group}:${f.kind}`,icon:"done",t:f.count===1&&f.title?f.title:`${actNum(f.count)} ${activityKindLabel(f.kind)} ${f.count===1?"job":"jobs"}`,d:activityFinishedDetail(f),mid:`<div class="d">${esc(f.took_ms?`${f.count>1?"Together took":"Took"} ${actSpan(f.took_ms)}`:"")}</div>`,where:actNode(f.nodes>1?`${f.nodes} nodes`:activityNodeName(f.node_id)),state:`<span class="muted" style="font-size:12.5px">${esc(actAgo(f.last_ms))}</span>`}));
  for(const r of (ACTIVITY_DVR.recent||[]).filter(r=>["done","partial"].includes(r.state)&&r.airing_end*1000>Date.now()-1800000))rows.push(activityRecDoneRow(r));
  if(!rows.length)return "";
  return actLane("lane:done","Just finished","last 30 minutes",rows.join(""),activityAdmin()?`<a href="#/activity" onclick="activityShowWork('all','finished');return false">All finished work →</a>`:"");
}

// Acknowledging an alert is a browser preference. It never changes a job.
// Keep the current occurrence only, and never store titles or error messages.
let activitySeenOwner="";
let activitySeen=new Map();
function activityAlertStamp(a){
  // Include the latest failure time even if the group and count are unchanged.
  const description=JSON.stringify([a.tone,a.at,a.t,a.revision??a.s]);
  let hash=0;
  for(let i=0;i<description.length;i++)hash=(Math.imul(31,hash)+description.charCodeAt(i))|0;
  return hash;
}
function activitySaveSeen(){
  try{if(ME?.id!=null)localStorage.setItem(activitySeenOwner,JSON.stringify([...activitySeen]));}catch{}
}
function activityAttentionState(d){
  const owner="activity.seen.v1:"+ME?.id;
  if(owner!==activitySeenOwner){
    activitySeenOwner=owner;
    activitySeen=new Map();
    ACTIVITY_UI.open.delete("lane:attn");
  }
  // Another tab may have restored or acknowledged items since the last poll.
  try{if(ME?.id!=null)activitySeen=new Map(JSON.parse(localStorage.getItem(owner)||"[]"));}catch{}
  const items=activityAttentionItems(d);
  const pending=items.filter(a=>activitySeen.get(a.key)!==activityAlertStamp(a));
  // A node filter can hide live issues. Only retire missing keys on a full view.
  if(!ACTIVITY_UI.scope&&d&&ACTIVITY_DATA.overview&&activitySeen.size){
    const active=new Set(items.map(a=>a.key));
    const before=activitySeen.size;
    for(const key of activitySeen.keys())if(!active.has(key))activitySeen.delete(key);
    if(activitySeen.size!==before)activitySaveSeen();
  }
  return {pending,seen:items.length-pending.length};
}
function activityAcknowledge(key){
  const d=ACTIVITY_DATA.detail;
  activityAttentionState(d);
  const items=activityAttentionItems(d);
  for(const a of items){
    if(key===null)activitySeen.delete(a.key);
    else if(key===undefined||a.key===key)activitySeen.set(a.key,activityAlertStamp(a));
  }
  if(key===null)ACTIVITY_UI.open.add("lane:attn");
  else if(!items.some(a=>activitySeen.get(a.key)!==activityAlertStamp(a)))ACTIVITY_UI.open.delete("lane:attn");
  activitySaveSeen();
  activityRepaint();
  const target=document.querySelector('#activity-root [data-key="lane:attn"] button, #activity-root .act-strip .act-restore');
  if(target&&target instanceof HTMLElement)target.focus();
}
function activityAttentionLane({pending,seen}){
  if(!pending.length)return "";
  const open=activityIsOpen("lane:attn");
  const stats=[["bad","error"],["warn","warning"],["acc","retry","retries"]].map(([tone,label,many])=>{
    const n=pending.filter(a=>a.tone===tone).length;
    return n?actPlural(n,label,many):"";
  }).filter(Boolean);
  if(seen)stats.push(`${seen} acknowledged`);
  const buttons=`<button type="button" aria-expanded="${open}" onclick="activityToggle('lane:attn')">${open?"Hide":"Show"} details</button><button type="button" onclick="activityAcknowledge()">Acknowledge all</button>
    ${seen?'<button type="button" onclick="activityAcknowledge(null)">Restore acknowledged</button>':""}`;
  const rows=open?pending.map(a=>`<div class="act-attn" data-key="${esc(a.key)}"><span class="act-dot ${a.tone}"></span><div class="b"><b>${esc(a.t)}</b><span>${esc(a.s)}</span></div><div class="acts">${a.acts}<button type="button" aria-label="Acknowledge: ${esc(a.t)}" data-alert="${esc(a.key)}" onclick="activityAcknowledge(this.dataset.alert)">Acknowledge</button></div></div>${a.det&&activityIsOpen(a.key)?`<div data-key="${esc(a.key)}:det">${a.det()}</div>`:""}`).join(""):"";
  return actLane("lane:attn","Needs attention",stats.join(" · "),rows,buttons,"attn");
}

function activityNowHtml(){
  const d=ACTIVITY_DATA.detail,admin=activityAdmin();
  const attnLane=activityAttentionLane(activityAttentionState(d));
  const watchers=activityWatchers(d);
  const nodes=new Set(watchers.map(x=>x.live?x.live.owner_node_id:(activityRoute(x.de)?.worker||x.de.node_id)).filter(Boolean));
  const watching=actLane("lane:watch","Watching",watchers.length?`${[actPlural(activityViewerCount(watchers),"viewer"),activitySharesLabel(watchers)].filter(Boolean).join(" · ")}${activityClustered(d)&&nodes.size?` on ${actPlural(nodes.size,"node")}`:""}`:"nobody",watchers.length?watchers.map(x=>activityWatchRow(x,d)).join(""):'<div class="act-idle">Nothing is playing.</div>');
  const rec=(ACTIVITY_DVR.rows||[]).filter(r=>activityInScope(r.observation&&r.observation.owner_node_id));
  const next=DVR_SHARED.overview&&DVR_SHARED.overview.next;
  const unknown=activityDvrUnknown();
  const recording=actLane("lane:rec","Recording",rec.length?actPlural(rec.length,"capture")+(unknown?" · status unavailable":""):unknown?"unknown":"nothing now",rec.length?rec.map(activityRecRow).join(""):unknown?`<div class="act-idle"><span class="warn">Recording status unavailable:</span> ${esc(unknown)}. A capture may be running; this lane says so when the recorder answers.</div>`:`<div class="act-idle">${next?`Next: <b style="color:var(--text)">${esc(next.title)}</b> at ${esc(liveTvClock(next.capture_start||next.airing_start))}${next.channel_name?` on ${esc(next.channel_name)}`:""}.`:"Nothing recording."}</div>`,'<a href="#/recordings/upcoming">Upcoming and saved →</a>');
  const openable=watchers.length||rec.length||(ACTIVITY_DATA.overview?.groups||[]).some(g=>g.running||g.queued);
  return `${openable?`<div class="act-xbar" data-key="xbar">${actXall()}</div>`:""}${attnLane}${watching}${recording}${activityBackgroundHtml(d)}${activityRecentHtml(d)}`;
}
