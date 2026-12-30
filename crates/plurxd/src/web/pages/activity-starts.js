"use strict";
// ---- Activity › Starts ------------------------------------------------------
// One row per media-session create, across the cluster: when, which title, who,
// from which client build, by which route, how it ended, where its time went
// (drawn on every row on one shared 10 s scale), how long the picture took,
// which node owns it, and whether the title has the index a fast start needs.
// A row opens in place for the exact numbers, earlier attempts and the actions.
// The rows are written by the node that handled each create (a node-local
// sidecar), so the page says which nodes did not answer: a start missing because
// its node was unreachable must never read as a start that did not happen.
const ACTIVITY_STARTS={cursor:null,history:[],epoch:0};
const ACTIVITY_STARTS_OUTCOMES={presented:"Presented",failed:"Failed",refused:"Refused",pending:"Waiting for the client",unobserved:"No client report"};
const ACTIVITY_STARTS_INDEX_STATES={indexed:"Indexed",partial:"Partly indexed",pending:"Not indexed",refused:"Can’t be indexed",unsupported:"Not needed"};
const ACTIVITY_STARTS_UNOBSERVED="No first-frame report reached the node that handled this start. The client may have reported to another node, or the viewer left before a picture. Unknown, not a failure.";
const ACTIVITY_STARTS_UNOBSERVED_SOLO="No first-frame report reached this server. The viewer may have left before a picture. Unknown, not a failure.";
const ACTIVITY_STARTS_REASONS={unhealthy:"marked unhealthy",unsupported:"cannot be asked",unreachable:"unreachable",local_unavailable:"could not be asked from this server",timed_out:"timed out",refused:"refused the request",http_error:"returned an error",invalid_response:"sent an unreadable answer"};
const ACTIVITY_STARTS_ROUTES={vod:"Indexed HLS",rolling:"Rolling HLS"};
// The create records its own phases (lookup, settings, plan, admission, …);
// the bar groups them into five bands so a row reads at a glance. The band for
// the picture is the client's time after the create answered: first frame
// minus the create's own time.
const ACTIVITY_STARTS_BANDS=[
  ["Authorize",["lookup","settings","admission"]],
  ["Plan",["plan","predecessor","placement"]],
  ["Index lookup",["vod","rolling"]],
  ["Producer start",["dispatch","worker","activation","registration","tail"]],
  ["First segment to picture",[]],
];
const ACTIVITY_STARTS_SCALE_MS=10000;
// A start is slow when its first frame (or, with no picture, the create alone)
// took 3 s or more.
const ACTIVITY_STARTS_SLOW_MS=3000;

function activityStartsMs(ms){
  if(!Number.isFinite(ms))return "—";
  return ms>=10000?`${(ms/1000).toFixed(0)} s`:ms>=1000?`${(ms/1000).toFixed(1)} s`:`${Math.round(ms)} ms`;
}
function activityStartsBand(name){const i=ACTIVITY_STARTS_BANDS.findIndex(([,names])=>names.includes(name));return i<0?3:i;}
function activityStartsBands(row){
  const ms=[0,0,0,0,0],phases=Array.isArray(row.phases)?row.phases:[];
  for(const p of phases)ms[activityStartsBand(p.name)]+=Number(p.ms)||0;
  const create=Number.isFinite(row.elapsed_ms)?row.elapsed_ms:ms.reduce((a,b)=>a+b,0);
  const counted=ms.reduce((a,b)=>a+b,0);if(create>counted)ms[3]+=create-counted;
  if(Number.isFinite(row.ttff_ms))ms[4]=Math.max(0,row.ttff_ms-create);
  return ms;
}
function activityStartsSlow(row){const t=Number.isFinite(row.ttff_ms)?row.ttff_ms:row.elapsed_ms;return Number.isFinite(t)&&t>=ACTIVITY_STARTS_SLOW_MS;}
function activityStartsPhaseBar(row){
  const ms=activityStartsBands(row);
  return `<div class="act-phase" role="img" aria-label="${esc(ms.map((m,i)=>`${ACTIVITY_STARTS_BANDS[i][0]} ${activityStartsMs(m)}`).join(", "))}">${ms.map((m,i)=>m?`<i class="p${i+1}" style="width:${Math.min(100,m/ACTIVITY_STARTS_SCALE_MS*100).toFixed(2)}%"></i>`:"").join("")}</div>`;
}
function activityStartsRoute(row){return row.route?ACTIVITY_STARTS_ROUTES[row.route]||row.route:"—";}
function activityStartsIndexLabel(row){const i=row.index||{};return i.action&&i.action.kind==="joining"?"Indexing":i.status?ACTIVITY_STARTS_INDEX_STATES[i.status]||i.status:"Unknown";}
function activityStartsOutcome(row,tries){
  const label=ACTIVITY_STARTS_OUTCOMES[row.outcome]||row.outcome;
  const tone=row.outcome==="presented"?"good":row.outcome==="failed"||row.outcome==="refused"?"bad":"";
  const code=row.outcome==="refused"?row.refusal:row.outcome==="failed"?row.failure:"";
  return `${actState(tone,label)}${activityStartsSlow(row)&&row.outcome==="presented"?' <span class="act-st warn">Slow</span>':""}${code?` <span class="mono" style="font-size:12px">${esc(code)}</span>`:""}${tries>1?` <span class="muted" style="font-size:12px">${esc(activityOrdinal(tries))} try</span>`:""}`;
}
// A refused create the client retries is the same start: fold earlier refused
// attempts for the same viewer and title (within a minute) under the attempt
// that followed, so the table counts starts and the drawer shows the tries.
function activityStartsFold(rows){
  const out=[],byStart=new Map();
  for(const row of rows){ // newest first
    const k=`${row.user_id}:${row.file_id}:${row.client_build}`,later=byStart.get(k);
    if(later&&row.outcome==="refused"&&later.row.at_unix_ms-row.at_unix_ms<=60000&&row.user_id!=null&&row.file_id!=null){later.tries.push(row);continue;}
    const entry={row,tries:[]};out.push(entry);byStart.set(k,entry);
  }
  return out;
}
function activityStartsNames(){return (ACTIVITY_DATA.starts&&ACTIVITY_DATA.starts.node_hostnames)||{};}
function activityStartsNode(id){return id?nodeLabel(activityStartsNames(),id):"—";}
function activityStartsMatches(e,f){
  const r=e.row;
  if(f.outcome!=="all"&&r.outcome!==f.outcome)return false;
  if(f.slow&&!activityStartsSlow(r))return false;
  if(f.route&&r.route!==f.route)return false;
  if(f.node&&(r.owner_node||r.node_id)!==f.node&&r.node_id!==f.node)return false;
  const q=f.q.trim().toLowerCase();
  return !q||[r.title,r.user,r.client_build].some(v=>v&&String(v).toLowerCase().includes(q));
}
// The engine that served a start: the route with what the session does to the
// video, and for a rolling start the reason the index did not serve it.
function activityStartsEngine(r){
  const route=activityStartsRoute(r),kind=r.engine==="copy"?"copy":r.engine==="transcode"?"transcode":"";
  const why=r.rolling_reason?` · not from the index: ${r.rolling_reason}${r.rolling_detail?` (${r.rolling_detail})`:""}`:"";
  return `${route}${kind?` · ${kind}`:""}${r.encoder&&r.encoder!==kind&&r.encoder!=="vod"?` · ${r.encoder}`:""}${why}`;
}
function activityStartsMedia(r){
  const s=r.source;if(!s)return "—";
  return [s.hdr_format||s.hdr||"SDR",s.video_codec,s.height?`${s.height}p`:"",s.container].filter(Boolean).join(" · ");
}
// The server's share of a rolling start: how long until it had a playlist to
// serve, what that playlist had to hold, and how fast the source was read.
function activityStartsFirstPlaylist(r){
  if(!Number.isFinite(r.first_publication_ms))return "—";
  const window={native:"native window",hlsjs:"web window",mpv:"mpv window"}[r.startup_policy]||r.startup_policy||"";
  const media=Number.isFinite(r.first_publication_media_ms)?`${Math.round(r.first_publication_media_ms/1000)} s of media`:"";
  const rate=r.first_publication_bytes>0&&r.first_publication_ms>0?`${(r.first_publication_bytes/1e6/(r.first_publication_ms/1000)).toFixed(1)} MB/s output`:"";
  return [`${activityStartsMs(r.first_publication_ms)} after the request`,window,media,rate].filter(Boolean).join(" · ");
}
function activityStartsDetailHtml(e){
  const r=e.row,i=r.index||{},action=i.action||{kind:"unknown"},bands=activityStartsBands(r),total=bands.reduce((a,b)=>a+b,0);
  const when=new Date(r.at_unix_ms);
  const indexLong=`${activityStartsIndexLabel(r)}${i.refusal?` · ${i.refusal}`:i.identities?` · ${i.present} of ${i.identities} copy pipelines`:""}`;
  const facts=actFacts([["Exact time",esc(`${when.toLocaleDateString()} ${when.toLocaleTimeString()}`)],...(activityClustered()?[["Handled by",esc(activityStartsNode(r.node_id))],["Stream owner",esc(activityStartsNode(r.owner_node))]]:[]),["Engine",esc(activityStartsEngine(r))],["Media",esc(activityStartsMedia(r))],["Start",esc(r.start_kind||"—")],["First playlist",esc(activityStartsFirstPlaylist(r))],["Index",esc(indexLong)],["Store time",esc(r.store_ms==null?"—":activityStartsMs(r.store_ms))]]);
  const tries=e.tries.length?actSection("Attempts",e.tries.length+1,...activityStartsNodeColumn([["When","14%"],["Result","16%"],["Handled by","14%"],["Reason","56%"]],
    [...e.tries].reverse().concat([r]).map(t=>[esc(new Date(t.at_unix_ms).toLocaleTimeString()),actState(t.outcome==="presented"?"good":t.outcome==="refused"||t.outcome==="failed"?"bad":"",ACTIVITY_STARTS_OUTCOMES[t.outcome]||t.outcome),esc(activityStartsNode(t.node_id)+(t.owner_node&&t.owner_node!==t.node_id?`, owned by ${activityStartsNode(t.owner_node)}`:"")),t.outcome==="refused"?`<span class="mono">${esc(t.refusal||"")}</span>${t.refusal_message?` · ${esc(t.refusal_message)}`:""}${t.retryable?" · the client retried":""}`:t.outcome==="failed"?`<span class="mono">${esc(t.failure||"")}</span>`:"—"]),2),""):"";
  // Every phase the create recorded, in order, under the band it is drawn in.
  const phases=(Array.isArray(r.phases)?r.phases:[]).map(p=>{const b=activityStartsBand(p.name),m=Number(p.ms)||0;
    return [`<i class="p${b+1}" style="display:inline-block;width:9px;height:9px;border-radius:2px;margin-right:8px"></i>${esc(p.name)} <span class="muted">· ${esc(ACTIVITY_STARTS_BANDS[b][0])}</span>`,esc(activityStartsMs(m)),`<div class="act-bar" style="margin:0;height:8px"><i class="p${b+1}" style="width:${total?Math.round(m/total*100):0}%"></i></div>`,esc(String(p.authority_reads??"—")),esc(String(p.local_reads??"—")),esc(String(p.mutations??"—"))];});
  if(bands[4])phases.push([`<i class="p5" style="display:inline-block;width:9px;height:9px;border-radius:2px;margin-right:8px"></i>First segment to picture <span class="muted">· on the client</span>`,esc(activityStartsMs(bands[4])),`<div class="act-bar" style="margin:0;height:8px"><i class="p5" style="width:${total?Math.round(bands[4]/total*100):0}%"></i></div>`,"—","—","—"]);
  const totals=[r.authority_reads,r.local_reads,r.mutations].some(v=>v!=null)?` · ${r.authority_reads??"—"} authority reads · ${r.local_reads??"—"} local reads · ${r.mutations??"—"} writes`:"";
  const time=actSection("Where the time went",`${activityStartsMs(total)}${Number.isFinite(r.ttff_ms)?"":" before it ended"}${totals}`,[["Phase","22%"],["Time","8%","mono"],["Share of this start","34%"],["Authority reads","12%","mono"],["Local reads","12%","mono"],["Writes","12%","mono"]],phases,"This start has no create to break down (direct or progressive play).");
  const busy=ACTIVITY_DATA.acting.has("index:"+r.attempt);
  let acts="";
  if(activityAdmin()&&(action.kind==="retry"||action.kind==="enqueue"))acts+=`<button class="pri"${busy?" disabled":""} onclick='activityStartsIndex(${esc(JSON.stringify(r.attempt))})'>${busy?"Requesting…":action.kind==="retry"?"Index now (retry the failed job)":"Index now"}</button>`;
  if(action.kind==="joining"&&action.request_id)acts+=`<button onclick='activityStartsJob(${esc(JSON.stringify(String(action.request_id)))})'>Indexing job →</button>`;
  const live=activityStartsLive(r);
  if(live)acts+=`<button onclick='ACTIVITY_UI.open.add(${esc(JSON.stringify(live))});activitySetTab("now")'>Open the live stream →</button>`;
  const note=r.outcome==="unobserved"?(activityClustered()?ACTIVITY_STARTS_UNOBSERVED:ACTIVITY_STARTS_UNOBSERVED_SOLO):r.outcome==="refused"&&r.refusal_message?r.refusal_message:live?"Still playing.":bands[2]>=total/2&&total>=ACTIVITY_STARTS_SLOW_MS?"Most of this start was spent looking for an index.":"";
  return actBox(facts+tries+time+actFoot(note,acts));
}
// The Now row of a stream this start opened, while it is still playing.
function activityStartsLive(r){
  const d=ACTIVITY_DATA.detail;if(!d)return "";
  const w=activityWatchers(d).find(x=>x.de&&r.file_id!=null&&x.de.file_id===r.file_id&&r.user&&x.de.user===r.user);
  return w?w.key:"";
}
function activityStartsJob(id){Object.assign(ACTIVITY_UI.work,{group:"analysis",state:"all",node:"",q:""});ACTIVITY_UI.open.add("job:"+id);activitySetTab("work");}
// The action is the server's own: a retry of the failed job or a request for
// the index. Nothing here decides what to run, so a stale button cannot start
// work the server did not offer for that row.
function activityStartsIndex(attempt){
  const row=(ACTIVITY_DATA.starts&&ACTIVITY_DATA.starts.rows||[]).find(r=>r.attempt===attempt),action=row&&row.index&&row.index.action;
  if(!activityAdmin()||!action||!action.path||!/^\/api\/v1\//.test(action.path))return;
  ACTIVITY_DATA.startsAt=0;
  return activityAct("index:"+attempt,"Indexing requested",()=>api(action.path.replace(/^\/api\/v1/,""),{method:action.method||"POST",body:action.body||{}}));
}
async function activityLoadStarts(generation){
  const s=ACTIVITY_DATA,epoch=ACTIVITY_STARTS.epoch;if(s.startsBusy)return;
  s.startsBusy=true;
  try{
    const query=new URLSearchParams({limit:"100"});if(ACTIVITY_STARTS.cursor)query.set("before",String(ACTIVITY_STARTS.cursor));
    const page=await api(`/activity/starts?${query}`);
    if(!activityCurrent(generation)||epoch!==ACTIVITY_STARTS.epoch)return;
    s.starts=page;s.startsAt=Date.now();s.startsError=null;
  }catch(e){if(epoch===ACTIVITY_STARTS.epoch){s.startsError=e.message||String(e);s.startsAt=Date.now();}}
  finally{s.startsBusy=false;activityRepaint();}
}
function activityStartsPage(cursor,back=false){
  const s=ACTIVITY_STARTS;
  if(!back){if(cursor==null)s.history=[];else s.history.push(s.cursor);}
  s.cursor=cursor;s.epoch++;ACTIVITY_DATA.starts=null;ACTIVITY_DATA.startsBusy=false;ACTIVITY_UI.frozen.delete("starts");
  activityRepaint();return activityLoadStarts(PAGE_RENDER_GENERATION);
}
function activityStartsNewer(){const s=ACTIVITY_STARTS;if(s.history.length)return activityStartsPage(s.history.pop(),true);}
function activityStartsSet(patch){Object.assign(ACTIVITY_UI.starts,patch);ACTIVITY_UI.frozen.delete("starts");activityRepaint();}
function activityStartsTiles(entries){
  const rows=entries.map(e=>e.row),pres=rows.filter(r=>r.outcome==="presented"),ttff=pres.map(r=>r.ttff_ms).filter(Number.isFinite).sort((a,b)=>a-b);
  const median=a=>a.length?a[Math.floor((a.length-1)/2)]:null;
  const slowest=pres.filter(r=>Number.isFinite(r.ttff_ms)).sort((a,b)=>b.ttff_ms-a.ttff_ms)[0];
  const failed=rows.filter(r=>r.outcome==="failed").length,refused=rows.filter(r=>r.outcome==="refused").length,retried=entries.reduce((n,e)=>n+e.tries.length,0);
  const unobserved=rows.filter(r=>r.outcome==="unobserved").length;
  const oldest=rows.length?rows[rows.length-1].at_unix_ms:null;
  const routes=[...new Set(rows.map(r=>r.route).filter(Boolean))].map(route=>[route,median(pres.filter(r=>r.route===route).map(r=>r.ttff_ms).filter(Number.isFinite).sort((a,b)=>a-b))]).filter(([,m])=>m!=null);
  const top=Math.max(1,...routes.map(([,m])=>m));
  const tile=(k,v,sub,cls="")=>`<div class="act-tile"><div class="act-k">${esc(k)}</div><div class="v ${cls}">${esc(v)}</div><div class="s">${esc(sub)}</div></div>`;
  return `<div class="act-tiles" data-key="starts-tiles">${tile("Starts shown",String(rows.length),`${pres.length} presented${oldest?` · since ${new Date(oldest).toLocaleTimeString([],{hour:"numeric",minute:"2-digit"})}`:""}`)}
    ${tile("Typical to first frame",ttff.length?activityStartsMs(median(ttff)):"—",ttff.length?"half were faster":"no pictures yet")}
    ${tile("Slowest",slowest?activityStartsMs(slowest.ttff_ms):"—",slowest?`${slowest.title||"file "+slowest.file_id} · ${activityStartsIndexLabel(slowest).toLowerCase()}`:"",slowest&&slowest.ttff_ms>=ACTIVITY_STARTS_SLOW_MS?"warn":"")}
    ${tile("Failed or refused",String(failed+refused),`${failed} failed · ${refused} refused${retried?`, ${retried} retried by the client`:""}`,failed+refused?"bad":"")}
    ${tile("No client report",String(unobserved),"unknown, not a failure")}
    <div class="act-tile" style="grid-column:span 2"><div class="act-k">Typical by route</div>${routes.length?`<div class="act-routebars" style="margin-top:6px">${routes.map(([route,m])=>`<span>${esc(ACTIVITY_STARTS_ROUTES[route]||route)}</span><div class="rb"><i style="width:${Math.round(m/top*100)}%"></i></div><span class="mono">${esc(activityStartsMs(m))}</span>`).join("")}</div>`:'<div class="s">No presented starts yet.</div>'}</div></div>`;
}
function activityStartsMissingHtml(page){
  if(page.directory_unavailable)return '<div class="act-attn bad" role="status" data-key="starts-missing"><b>Starts are incomplete.</b> The cluster directory could not be read, so other nodes’ starts are missing from this page.</div>';
  const missing=(page.nodes||[]).filter(n=>n.status==="unavailable");
  return missing.length?`<div class="act-attn bad" role="status" aria-live="polite" data-key="starts-missing"><b>Starts are incomplete.</b> ${esc(missing.map(n=>`${activityStartsNode(n.node_id)} ${ACTIVITY_STARTS_REASONS[n.reason]||n.reason}`).join("; "))}. Starts handled by those nodes are missing from this page.</div>`:"";
}
// A standalone server has one place a start can run: no node column.
function activityStartsNodeColumn(head,rows,i){return activityClustered()?[head,rows]:actOmitColumn(head,rows,i);}
function activityStartsRowHtml(e){
  const r=e.row,key="start:"+r.attempt,open=activityIsOpen(key),when=new Date(r.at_unix_ms),slow=activityStartsSlow(r);
  const title=r.title?esc(r.title):`<span class="muted">file ${esc(String(r.file_id??"?"))}</span>`;
  const via=r.owner_node&&r.owner_node!==r.node_id?` <span class="muted">via ${esc(activityStartsNode(r.node_id))}</span>`:"";
  const idx=r.index&&r.index.action&&r.index.action.kind==="joining"&&r.index.action.request_id?`Indexing · <a href="#/activity" onclick='activityStartsJob(${esc(JSON.stringify(String(r.index.action.request_id)))});return false'>job →</a>`:esc(activityStartsIndexLabel(r));
  return `<tr class="nrow" data-key="${esc(key)}" data-row-key="${esc(r.attempt)}" data-open-key="${esc(key)}" onclick='activityRowClick(event,${esc(JSON.stringify(key))})'><td>${activityChevron(key)} ${esc(when.toLocaleTimeString([],{hour:"numeric",minute:"2-digit"}))}</td><td><div class="t">${title}</div></td><td>${esc(r.user||"—")}</td><td>${esc(r.client_build||"—")}</td><td>${esc(activityStartsRoute(r))}</td><td>${activityStartsOutcome(r,e.tries.length+1)}</td><td>${activityStartsPhaseBar(r)}</td><td class="mono ${slow?"warn":""}">${Number.isFinite(r.ttff_ms)?esc(activityStartsMs(r.ttff_ms)):"—"}</td>${activityClustered()?`<td>${esc(activityStartsNode(r.owner_node||r.node_id))}${via}</td>`:""}<td>${idx}</td></tr>
    <tr class="drawer" data-key="det:${esc(key)}"${open?"":" hidden"}><td colspan="${activityClustered()?10:9}">${open?activityStartsDetailHtml(e):""}</td></tr>`;
}
function activityStartsTabHtml(){
  const page=ACTIVITY_DATA.starts,f=ACTIVITY_UI.starts;
  if(!page)return `<div class="act-empty" style="margin-top:16px" data-key="starts-empty">${ACTIVITY_DATA.startsError?esc(ACTIVITY_DATA.startsError):activityClustered()?"Reading starts from every node…":"Reading starts…"}</div>`;
  const all=activityStartsFold(page.rows||[]),count=o=>all.filter(e=>o==="all"||e.row.outcome===o).length;
  const seg=[["all","All"],["presented","Presented"],["failed","Failed"],["refused","Refused"],["unobserved","No report"]].map(([o,l])=>`<button aria-pressed="${f.outcome===o}" onclick='activityStartsSet({outcome:${JSON.stringify(o)}})'>${l} ${count(o)}</button>`).join("");
  const routes=[...new Set(all.map(e=>e.row.route).filter(Boolean))],nodes=[...new Set(all.flatMap(e=>[e.row.node_id,e.row.owner_node]).filter(Boolean))];
  const shown=all.filter(e=>activityStartsMatches(e,f));
  const held=activityHeld("starts",shown,e=>e.row.attempt);
  const answered=(page.nodes||[]).filter(n=>n.status==="answered").length,total=(page.nodes||[]).length;
  return `<div style="margin-top:16px">${activityStartsMissingHtml(page)}${ACTIVITY_DATA.startsError?`<div class="act-attn bad" role="alert" data-key="starts-error">Could not refresh: ${esc(ACTIVITY_DATA.startsError)} · showing what was last read</div>`:""}${activityStartsTiles(all)}
  <section class="act-lane" style="margin:0" data-key="lane:starts"><div class="act-toolbar"><div class="act-seg">${seg}</div><button aria-pressed="${f.slow}" onclick="activityStartsSet({slow:${!f.slow}})">Slow only</button><input type="search" data-key="starts-q" placeholder="Title, viewer or client" value="${esc(f.q)}" oninput="activityStartsSet({q:this.value})" style="flex:1;min-width:120px"><select aria-label="Route" onchange="activityStartsSet({route:this.value})"><option value="">Any route</option>${routes.map(r=>`<option value="${esc(r)}"${f.route===r?" selected":""}>${esc(ACTIVITY_STARTS_ROUTES[r]||r)}</option>`).join("")}</select>${activityClustered()?`<select aria-label="Node" onchange="activityStartsSet({node:this.value})"><option value="">Any node</option>${nodes.map(n=>`<option value="${esc(n)}"${f.node===n?" selected":""}>${esc(activityStartsNode(n))}</option>`).join("")}</select>`:""}${actXall()}</div>
  <div class="act-pad" style="border-bottom:1px solid var(--line)"><div class="act-legend">${ACTIVITY_STARTS_BANDS.map(([l],i)=>`<span><i class="p${i+1}"></i>${esc(l)}</span>`).join("")}<span>Bars share one scale: full width is 10 s.</span></div></div>
  ${activityNewMarker("starts",held.fresh)}
  <table class="act-ntable act-starts"><colgroup><col style="width:9%"><col style="width:14%"><col style="width:9%"><col style="width:10%"><col style="width:8%"><col style="width:13%"><col style="width:15%"><col style="width:7%">${activityClustered()?'<col style="width:8%">':""}<col style="width:${activityClustered()?7:15}%"></colgroup><thead><tr><th>When</th><th>Title</th><th>Viewer</th><th>Client</th><th>Route</th><th>Outcome</th><th>Where the time went</th><th>First frame</th>${activityClustered()?"<th>Node</th>":""}<th>Index</th></tr></thead><tbody ${activityHoldAttrs("starts")}>${held.rows.map(activityStartsRowHtml).join("")||`<tr data-key="none"><td colspan="${activityClustered()?10:9}" class="act-dempty">${all.length?"No starts match these filters.":activityClustered()?"No starts recorded on the nodes that answered.":"No starts recorded yet."}</td></tr>`}</tbody></table>
  <div class="act-toolbar" style="border-top:1px solid var(--line);border-bottom:0"><span class="muted" style="font-size:12.5px">Newest first${activityClustered()&&total?` · ${answered===total?`all ${total} nodes answered`:`${answered} of ${total} nodes answered`}`:""} · click a row to open it</span><span style="flex:1"></span>${ACTIVITY_STARTS.history.length?'<button onclick="activityStartsNewer()">Newer</button>':""}${page.next_before?`<button onclick="activityStartsPage(${esc(JSON.stringify(page.next_before))})">Older</button>`:""}</div></section></div>`;
}
