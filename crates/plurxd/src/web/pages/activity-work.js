"use strict";
// ---- Activity › Work ------------------------------------------------------
// One queue for every kind of background work. The bar across the top is the
// kind of work; picking one filters the same table and the counts under it.
// Analysis is a group here, with its everyday settings, coverage, failures by
// cause and repairs; there is no separate analysis page.
const ACTIVITY_ANALYSIS={settings:null,settingsAt:0,coverage:null,coverageAt:0,repairs:null,repairsAt:0,busy:false};
const ACTIVITY_GROUP_BLURB={
  library:"Scans libraries for new, changed and removed files and fetches their metadata.",
  analysis:"Indexes each file so it can start instantly and seek anywhere, and finds intro and credit markers.",
  dv:"Measures Dolby Vision titles so devices that can’t play the original get the best version they can.",
  prep:"Prepares output ahead of playback: pre-transcodes, copies and offline downloads.",
  subtitles:"Prepares, translates and keeps subtitle tracks.",
  housekeeping:"Everything that keeps the server tidy: repairs, verification and clean-up.",
};
function activityKindLabel(kind){return ({library_scan:"library scan",metadata_refresh:"metadata refresh",fragment_index_build:"media index",fragment_index_publish:"index publish",dv_title_scan:"title scan",dv_refit:"curve fit",hdr10plus_generation:"HDR10+ generation"})[kind]||String(kind||"work").replace(/_/g," ");}
function activityCauseTitle(code){return analysisErrorInfo(code).title;}
function activityCauseWhere(c){
  const nodes=(c.nodes||[]).map(activityNodeName).filter(Boolean);
  const info=analysisErrorInfo(c.code);
  return `${nodes.length===1?`All on ${nodes[0]}. `:nodes.length?`On ${nodes.join(", ")}. `:""}${info.next}`;
}
function activityPaceText(g){
  if(!g)return "";
  if(!g.queued&&!g.running)return "";
  if(!g.pace_per_min)return g.queued?"no completions in 15 min":"";
  const rate=g.pace_per_min>=10?Math.round(g.pace_per_min):g.pace_per_min.toFixed(1);
  return `about ${rate} a minute${g.eta_ms!=null&&g.queued?`, ${actSpan(g.eta_ms)} left`:""}`;
}
function activityWorkTabCount(o){
  const r=o.groups.reduce((n,g)=>n+g.running,0),q=o.groups.reduce((n,g)=>n+g.queued,0);
  return r||q?`${r} running · ${actNum(q)} queued`:"";
}

// ---- data ------------------------------------------------------------------
// The list route serves at most 100 rows a page. Past that, Load more asks for
// one more page each time, and every refresh re-reads that many pages so the
// rows already on screen stay current (capped so a refresh stays cheap).
const ACTIVITY_WORK_PAGE=100,ACTIVITY_WORK_MAX=1000;
function activityWorkQuery(){
  const w=ACTIVITY_UI.work,p=new URLSearchParams({state:w.state,limit:String(Math.min(ACTIVITY_WORK_PAGE,w.limit))});
  if(w.group!=="all")p.set("group",w.group);if(w.node)p.set("node_id",w.node);if(w.by)p.set("by",w.by);if(w.q)p.set("q",w.q);
  return String(p);
}
async function activityLoadWork(generation,force){
  const s=ACTIVITY_DATA,url=activityWorkQuery(),epoch=ACTIVITY_EPOCH;
  if(s.workBusy)return;
  if(!force&&s.workKey===url&&Date.now()-s.workAt<3000)return;
  s.workBusy=true;
  try{
    const page=await api(`/cluster/jobs?${url}`);
    let want=ACTIVITY_UI.work.limit-(page.jobs||[]).length;
    // Pages past the first are re-read every 15 s, not on every refresh; in
    // between, the rows already read stay, each job once.
    const prev=s.work,deep=force||s.workKey!==url||Date.now()-(s.workDeepAt||0)>=15000;
    if(want>0&&!deep&&prev&&prev.deep){
      const seen=new Set((page.jobs||[]).map(j=>j.id));
      page.jobs=(page.jobs||[]).concat(prev.deep.filter(j=>!seen.has(j.id)).slice(0,want));
      page.next_cursor=prev.deepCursor;page.deep=prev.deep;page.deepCursor=prev.deepCursor;want=0;
    }
    const firstLen=(page.jobs||[]).length;
    while(want>0&&page.next_cursor&&epoch===ACTIVITY_EPOCH&&url===activityWorkQuery()){
      const more=await api(`/cluster/jobs?${url}&cursor=${encodeURIComponent(page.next_cursor)}`);
      // The queue moves between pages: a job seen on an earlier page is kept
      // once, and a page that adds nothing new ends the read.
      const seen=new Set((page.jobs||[]).map(j=>j.id)),fresh=(more.jobs||[]).filter(j=>!seen.has(j.id));
      page.jobs=(page.jobs||[]).concat(fresh);page.next_cursor=more.next_cursor;want-=fresh.length;
      if(!fresh.length)break;
    }
    if(deep&&firstLen<(page.jobs||[]).length){page.deep=page.jobs.slice(firstLen);page.deepCursor=page.next_cursor;s.workDeepAt=Date.now();}
    if(epoch!==ACTIVITY_EPOCH||!activityCurrent(generation)||url!==activityWorkQuery())return;
    s.work=page;s.workKey=url;s.workAt=Date.now();s.workError=null;
  }catch(e){if(epoch===ACTIVITY_EPOCH&&activityCurrent(generation))s.workError=e.message||String(e);}
  finally{if(epoch===ACTIVITY_EPOCH){s.workBusy=false;activityRepaint();}}
  if(epoch!==ACTIVITY_EPOCH)return;
  if(ACTIVITY_UI.work.group==="analysis")activityLoadAnalysis(generation);
}
async function activityLoadAnalysis(generation){
  const a=ACTIVITY_ANALYSIS,now=Date.now(),epoch=ACTIVITY_EPOCH;if(a.busy)return;
  a.busy=true;
  // Each answer lands only in the session that asked for it.
  const mine=f=>v=>{if(epoch===ACTIVITY_EPOCH)f(v);};
  try{
    const jobs=[];
    if(now-a.settingsAt>30000)jobs.push(api("/settings").then(mine(v=>{a.settings=v;a.settingsAt=now;})));
    if(now-a.coverageAt>30000)jobs.push(api("/analysis/coverage").then(mine(v=>{a.coverage=v;a.coverageAt=now;}),mine(()=>{a.coverageAt=now;})));
    if(now-a.repairsAt>60000)jobs.push(activityLoadRepairs().then(mine(v=>{a.repairs=v;a.repairsAt=now;}),mine(()=>{a.repairsAt=now;})));
    await Promise.all(jobs);
  }catch(e){}
  finally{if(epoch===ACTIVITY_EPOCH){a.busy=false;if(activityCurrent(generation))activityRepaint();}}
}
// Repairs appear only when there is something to repair. Both checks are the
// servers' own dry runs: nothing changes until the operator applies them.
async function activityLoadRepairs(){
  const [reconcile,legacy]=await Promise.all([
    api("/analysis/reconcile",{method:"POST",body:{dry_run:true,cursor:"",reassign_unavailable:false}}).catch(()=>null),
    api("/analysis/reopen",{method:"POST",body:{dry_run:true,limit:500,component:"fragment_index",repair_revision:"video-completion-v1"}}).catch(()=>null)]);
  return {reconcile:reconcile?(reconcile.candidates||[]).filter(r=>r.eligible):[],reconcileMore:!!(reconcile&&reconcile.next_cursor),
    legacy:legacy?(legacy.candidates||[]).filter(r=>r.eligibility==="eligible"):[],names:reconcile&&reconcile.node_hostnames||{}};
}

// ---- filters -----------------------------------------------------------------
function activityWorkSet(patch){
  Object.assign(ACTIVITY_UI.work,patch,{limit:50});ACTIVITY_DATA.workAt=0;
  activityRepaint();activityLoadWork(PAGE_RENDER_GENERATION,true);
}
let ACTIVITY_WORK_SEARCH=0;
function activityWorkSearch(value){clearTimeout(ACTIVITY_WORK_SEARCH);ACTIVITY_WORK_SEARCH=setTimeout(()=>activityWorkSet({q:value.trim()}),250);}
function activityWorkMore(){const l=ACTIVITY_UI.work.limit;ACTIVITY_UI.work.limit=Math.min(ACTIVITY_WORK_MAX,l<ACTIVITY_WORK_PAGE?ACTIVITY_WORK_PAGE:l+ACTIVITY_WORK_PAGE);ACTIVITY_DATA.workAt=0;activityLoadWork(PAGE_RENDER_GENERATION,true);}
function activitySelect(id,on){if(on)ACTIVITY_UI.selected.add(id);else ACTIVITY_UI.selected.delete(id);activityRepaint();}
// Bulk actions run the same verb on every selected row it applies to; the
// rows it does not apply to are skipped and named.
async function activityBulk(verb){
  const rows=(ACTIVITY_DATA.work&&ACTIVITY_DATA.work.jobs||[]).filter(j=>ACTIVITY_UI.selected.has(j.id));
  const fits=j=>verb==="cancel"?["queued","running"].includes(j.state):verb==="front"?j.state==="queued"&&!j.blocked:["failed","cancelled"].includes(j.state)&&j.retry_supported;
  const go=rows.filter(fits),skip=rows.filter(j=>!fits(j));
  let done=0;const failed=[];const epoch=ACTIVITY_EPOCH;
  for(const j of go){
    // Signed out mid-batch: the rest would act as nobody, so stop.
    if(epoch!==ACTIVITY_EPOCH)return;
    try{await api(`/cluster/jobs/${encodeURIComponent(j.id)}/${verb==="cancel"?"cancel":verb==="front"?"front":"retry"}`,{method:"POST",body:verb==="retry"?{request_id:crypto.randomUUID()}:{}});done++;}
    catch(e){failed.push(`${j.title||activityKindLabel(j.kind)}: ${e.message}`);}
  }
  const said=[`${done} done`,skip.length?`skipped ${skip.map(j=>j.title||activityKindLabel(j.kind)).join(", ")} (doesn’t apply)`:"",failed.length?`failed ${failed.join("; ")}`:""].filter(Boolean).join(" · ");
  toast(said);ACTIVITY_UI.selected.clear();ACTIVITY_DATA.overviewAt=0;
  await activityPoll(PAGE_RENDER_GENERATION,true);
}
async function activitySaveSetting(body,label){
  return activityAct("setting:"+Object.keys(body)[0],label,async()=>{const v=await api("/settings",{method:"PUT",body});ACTIVITY_ANALYSIS.settings=v;ACTIVITY_ANALYSIS.settingsAt=Date.now();return v;});
}
function activityMeasureCoverage(){return activityAct("coverage","Measuring coverage in the background",async()=>{await api("/analysis/coverage",{method:"POST",body:{}});ACTIVITY_ANALYSIS.coverageAt=0;});}
async function activityApplyReconcile(){
  const r=ACTIVITY_ANALYSIS.repairs;if(!r||!r.reconcile.length)return;
  ACTIVITY_UI.open.delete("review:reconcile");
  const epoch=ACTIVITY_EPOCH;
  return activityAct("repair:reconcile","Requests re-created",async()=>{
    let n=0;
    // The preview is spent whatever happens: a partial apply leaves rows that
    // changed, so the next poll reads a fresh dry run before anything is offered.
    try{
      for(let i=0;i<r.reconcile.length;i+=100){
        if(epoch!==ACTIVITY_EPOCH)return {note:"Stopped: signed out"};
        const done=await api("/analysis/reconcile",{method:"POST",body:{dry_run:false,reassign_unavailable:false,candidates:r.reconcile.slice(i,i+100).map(({request_id,candidate_id})=>({request_id,candidate_id}))}});
        n+=(done.results||[]).filter(x=>x.status==="reconciled").length;
      }
    }catch(e){throw new Error(`${n} re-created, then: ${e.message||e}`);}
    finally{if(epoch===ACTIVITY_EPOCH)ACTIVITY_ANALYSIS.repairsAt=0;}
    return {note:`${n} re-created for the current engine`};
  });
}
async function activityApplyLegacy(){
  const r=ACTIVITY_ANALYSIS.repairs;if(!r||!r.legacy.length)return;
  ACTIVITY_UI.open.delete("review:legacy");
  return activityAct("repair:legacy","Repairs queued",async()=>{
    let done;
    try{done=await api("/analysis/reopen",{method:"POST",body:{dry_run:false,limit:500,component:"fragment_index",repair_revision:"video-completion-v1",candidates:r.legacy}});}
    finally{ACTIVITY_ANALYSIS.repairsAt=0;}
    return {note:`${(done.results||[]).filter(x=>x.status==="created").length} repairs queued`};
  });
}

// A repair says what it will change before it runs: Review opens this list in
// place (kept open through refreshes like any opened row), and only its own
// button applies exactly the rows it shows.
function activityReconcileReason(reason){
  return ({engine_changed:"Worker version changed",source_changed:"Source file changed",target_changed:"Move to this node",current:"Current request — keep waiting",worker_owned:"Already assigned to a worker",other_component:"Managed by another analysis worker",producer_owned:"Managed by predictive preparation",worker_unknown:"Target node unavailable or needs an update",rebuild_target:"Rebuild requires its original node; restore it or cancel the request before requesting a new rebuild",source_missing:"Source no longer in the catalog",source_unavailable:"Source unavailable on this node"})[reason]||String(reason||"").replace(/_/g," ");
}
function activityRepairReviewHtml(kind,r){
  if(!activityIsOpen("review:"+kind))return "";
  const rows=kind==="reconcile"?r.reconcile:r.legacy,names=r.names||{},node=id=>id?nodeLabel(names,id)||activityNodeName(id):"Any node";
  const shown=rows.slice(0,50).map(row=>kind==="reconcile"
    ?[esc(row.title||`file ${row.file_id??"?"}`),esc(activityReconcileReason(row.reason)),esc(node(row.target_node_id)),esc(node(row.replacement_node_id||row.target_node_id))]
    :[esc(row.title||`file ${row.file_id??"?"}`),esc(row.component?String(row.component).replace(/_/g," "):"Media index"),esc(row.reason?String(row.reason).replace(/_/g," "):"Stopped early")]);
  const cols=kind==="reconcile"?[["File","34%"],["Why","30%"],["Now waiting for","18%"],["After","18%"]]:[["File","40%"],["What","25%"],["Why","35%"]];
  const more=rows.length>50?` · first 50 of ${actNum(rows.length)}`:"";
  const apply=kind==="reconcile"
    ?`<button class="pri"${activityBusy("repair:reconcile")} onclick="activityApplyReconcile()">Re-create these ${esc(actNum(rows.length))}</button>`
    :`<button class="pri"${activityBusy("repair:legacy")} onclick="activityApplyLegacy()">Index these ${esc(actNum(rows.length))} again</button>`;
  const note=kind==="reconcile"?"Each request is re-created for the current engine. Nothing is deleted; finished results and attempt history are kept.":"Each file is indexed again. Complete indexes are not replaced.";
  return `<div class="act-pad" data-key="review:${kind}">${actBox(actSection(kind==="reconcile"?"These requests change":"These files are indexed again",`${actNum(rows.length)}${more}`,cols,shown,"Nothing to change.")
    +actFoot(note,`${apply}<button onclick="activityToggle('review:${kind}',false)">Cancel</button>`))}</div>`;
}
// ---- painting ------------------------------------------------------------------
function activityGroupBarHtml(o){
  const on=ACTIVITY_UI.work.group;
  const all=o?{running:o.groups.reduce((n,g)=>n+g.running,0),queued:o.groups.reduce((n,g)=>n+g.queued,0),failed:o.groups.reduce((n,g)=>n+g.failed_24h,0)}:null;
  const cell=(id,label,g)=>{
    const idle=g&&!g.running&&!g.queued;
    const line=!g?"—":idle?`Idle${g.last_finished_ms?` · ran ${actAgo(g.last_finished_ms)}`:""}`:[g.running?`${g.running} running`:"",g.queued?`${actNum(g.queued)} queued`:""].filter(Boolean).join(" · ");
    const extra=g&&g.paused?["Paused","warn"]:g&&g.blocked?[`${g.blocked} blocked`,"warn"]:g&&g.failed_24h?[`${actNum(g.failed_24h)} failed`,"bad"]:null;
    return `<button role="tab" data-key="g:${id}" aria-selected="${on===id}" class="${idle?"idle":""}" onclick='activityWorkSet({group:${esc(JSON.stringify(id))},state:"active"})'><b>${esc(label)}</b><small>${esc(line)}</small>${extra?`<small class="${extra[1]}">${esc(extra[0])}</small>`:""}</button>`;
  };
  return `<div class="act-gbar" role="tablist" aria-label="Kind of work" style="--groups:${ACTIVITY_GROUPS.length+1}" data-key="gbar">${cell("all","All work",all&&{running:all.running,queued:all.queued,failed_24h:all.failed,blocked:0,paused:o.paused_all})}${ACTIVITY_GROUPS.map(([id,label])=>cell(id,label,o&&o.groups.find(g=>g.id===id))).join("")}</div>`;
}
function activityWorkTilesHtml(o){
  const d=ACTIVITY_DATA.detail||{},group=ACTIVITY_UI.work.group,gs=o?o.groups.filter(g=>group==="all"||g.id===group):[];
  const sum=k=>gs.reduce((n,g)=>n+(g[k]||0),0);
  const nodes=new Set((o&&o.running||[]).filter(j=>group==="all"||j.group===group).map(j=>j.owner_node_id).filter(Boolean));
  const causes=(o&&o.causes||[]).filter(c=>group==="all"||c.group===group);
  const oldest=o&&(o.oldest_queued_ms||{})[group]||null;
  const tile=(k,v,s,cls="")=>`<div class="act-tile"><div class="act-k">${esc(k)}</div><div class="v ${cls}">${esc(v)}</div><div class="s">${esc(s)}</div></div>`;
  const ch=o&&o.churn;
  return `<div class="act-tiles" data-key="tiles">${tile("Running",o?String(sum("running")):"—",activityClustered(d)?`on ${actPlural(nodes.size,"node")}`:"on this server")}${tile("Queued",o?actNum(sum("queued")):"—",oldest?`oldest ${actSpan(Date.now()-oldest)}`:gs.length===1&&activityPaceText(gs[0])||"")}${tile("Blocked",o?String(sum("blocked")):"—","can’t start as things are",sum("blocked")?"warn":"")}${tile("Failed",o?actNum(sum("failed_24h")):"—",`last 24 h · ${actPlural(causes.length,"cause")}`,sum("failed_24h")?"bad":"")}${tile("Churn · 5 min",ch?String(ch.retries+ch.yields+ch.lost_leases):"—",ch?`${actPlural(ch.retries,"retry","retries")} · ${actPlural(ch.yields,"yield")} · ${actPlural(ch.lost_leases,"lost lease")}`:"")}</div>`;
}
function activitySlotsText(){
  const d=ACTIVITY_DATA.detail||{},w=d.workers||{},ids=Object.keys(w).filter(id=>Date.now()-w[id].observed_at_ms<30000);
  if(!ids.length)return "Slots in use: unknown";
  const u=ids.reduce((n,id)=>n+Number(w[id].heavy_in_use||0),0),l=ids.reduce((n,id)=>n+Number(w[id].heavy_limit||0),0);
  return `Slots in use: ${u} of ${l} heavy${ids.length<Object.keys(w).length?" (partial)":""}`;
}
function activityAllControlHtml(o){
  const paused=o&&o.paused_all;
  return `<section class="act-lane" data-key="lane:all"><div class="act-ctl" style="border-top:0"><b>All background work</b><button${activityBusy("pause:all")} onclick="activityPauseGroup(null,${!paused})">${paused?"Resume all":"Pause all"}</button><span class="muted">${paused?"Paused: nothing new starts until you resume.":"Running jobs finish; nothing new starts. Playback and recording are never paused."}</span><span style="flex:1"></span><span class="muted">${esc(activitySlotsText())} · <a href="#/activity" onclick="activitySetTab('nodes');return false">by node →</a></span></div></section>`;
}
function activityCausesHtml(group,o){
  const causes=(o&&o.causes||[]).filter(c=>c.group===group);
  if(!causes.length)return "";
  const total=causes.reduce((n,c)=>n+c.count,0);
  return actLane("lane:causes","Failed, by cause",`${actPlural(total,"job")} · grouped across the whole queue, not just this page`,causes.map(c=>{
    const info=analysisErrorInfo(c.code),tone=info.tone==="bad"?"bad":info.tone==="warn"?"warn":"",other=c.retryable&&activityClustered()&&Object.keys(activityNames()).length>1;
    return `<div class="act-cause" data-key="cause:${esc(c.code)}"><span class="act-dot ${tone}"></span><div class="b"><b>${esc(info.title)} · ${esc(actPlural(c.count,"job"))}</b><span>${esc(activityCauseWhere(c))}</span></div><button onclick='activityWorkSet({state:"failed",q:"cause:"+${esc(JSON.stringify(c.code))}})'>Show</button>${c.retryable?`<button${activityBusy(`cause:${c.group}:${c.code}`)} onclick='activityRetryCause(${esc(JSON.stringify(c.group))},${esc(JSON.stringify(c.code))})'>Retry all ${actNum(c.count)}</button>`:""}${other?`<button onclick='activityChooseNode(${esc(JSON.stringify((c.nodes||[])[0]||""))},node=>activityRetryCause(${esc(JSON.stringify(c.group))},${esc(JSON.stringify(c.code))},node))'>Retry on another node</button>`:""}</div>`;
  }).join(""),"","attn");
}
function activityGroupHeaderHtml(group,o){
  const g=o&&o.groups.find(x=>x.id===group);
  const line=g?[`${g.running} running`,`${actNum(g.queued)} queued`,activityPaceText(g)].filter(Boolean).join(" · "):"";
  const pause=g?`<button${activityBusy("pause:"+group)} onclick='activityPauseGroup(${esc(JSON.stringify(group))},${!g.paused})'>${g.paused?"Resume":"Pause"} ${esc(activityGroupLabel(group).toLowerCase())}</button>`:"";
  const settings={library:["#/settings/libraries","Library settings"],dv:["#/settings/playback","Dolby Vision settings"],prep:["#/settings/playback","Preparation settings"],subtitles:["#/settings/subtitles","Subtitle settings"],housekeeping:["#/settings/maintenance","Maintenance settings"]}[group];
  return actLane("lane:group",activityGroupLabel(group),ACTIVITY_GROUP_BLURB[group]||"",`<div class="act-ctl" style="border-top:0">${pause}<span class="muted">${esc(line||"Idle")}${g&&g.paused?" · paused: running work finishes, nothing new starts":""}</span><span style="flex:1"></span>${settings?`<a href="${settings[0]}">${esc(settings[1])} →</a>`:""}</div>`)+activityCausesHtml(group,o);
}
function activityAnalysisHeaderHtml(o){
  const a=ACTIVITY_ANALYSIS,s=a.settings||{},g=o&&o.groups.find(x=>x.id==="analysis");
  const cov=a.coverage&&a.coverage.last,tot=cov&&cov.total,running=a.coverage&&a.coverage.running;
  const files=tot?Number(tot.files)||0:0,ready=tot?Number(tot.indexed)||0:0,failed=tot?(Number(tot.refused)||0):0;
  // Files whose node did not answer are unknown: neither ready nor queued.
  const unknown=tot?(Number(tot.unobserved)||0)+(Number(tot.unavailable)||0):0;
  const queued=tot?Math.max(0,files-ready-failed-unknown-(Number(tot.unsupported)||0)):0;
  const pct=n=>files?Math.max(0,Math.min(100,n/files*100)).toFixed(1):0;
  const head=tot?`<div style="display:flex;gap:16px;align-items:baseline;flex-wrap:wrap"><b style="font-size:19px">${esc(actNum(ready))} of ${esc(actNum(files))} files ready</b><span class="muted" style="font-size:13px">measured ${esc(cov.finished_at_ms?actAgo(cov.finished_at_ms):"earlier")}${cov.node_id&&activityClustered()?` on ${esc(activityNodeName(cov.node_id))}`:""} · ${running?`measuring ${esc(actNum(running.files_done))} of ${esc(actNum(running.files_total))}…`:`<a href="#/activity" onclick="activityMeasureCoverage();return false">measure again</a>`}</span></div>
    <div class="act-cover" role="img" aria-label="${esc(`${pct(ready)}% ready, ${pct(queued)}% queued, ${pct(failed)}% failed`)}"><i style="width:${pct(ready)}%;background:var(--good)"></i><i style="width:${pct(queued)}%;background:var(--act-busy)"></i><i style="width:${pct(failed)}%;background:var(--bad)"></i></div>
    <div class="act-legend"><span><i style="background:var(--good)"></i>Ready ${esc(actNum(ready))}</span><span><i style="background:var(--act-busy)"></i>Queued or running ${esc(actNum(queued))}</span><span><i style="background:var(--bad)"></i>Failed ${esc(actNum(failed))}</span>${unknown?`<span class="warn">Unknown ${esc(actNum(unknown))}: their node did not answer</span>`:""}${g&&g.pace_per_min&&g.queued?`<span>At ${esc(activityPaceText(g))} the queue empties.</span>`:""}</div>`
    :cov&&cov.error?`<div style="display:flex;gap:16px;align-items:baseline;flex-wrap:wrap"><b style="font-size:19px" class="bad">Coverage measurement failed</b><span class="muted" style="font-size:13px">${esc(cov.error)}${cov.node_id&&activityClustered()?` · on ${esc(activityNodeName(cov.node_id))}`:""} · ${running?`measuring ${esc(actNum(running.files_done))} of ${esc(actNum(running.files_total))}…`:`<a href="#/activity" onclick="activityMeasureCoverage();return false">try again</a>`}</span></div>`
    :`<div style="display:flex;gap:16px;align-items:baseline;flex-wrap:wrap"><b style="font-size:19px">Coverage not measured yet</b><span class="muted" style="font-size:13px">${running?`measuring ${esc(actNum(running.files_done))} of ${esc(actNum(running.files_total))}…`:`<a href="#/activity" onclick="activityMeasureCoverage();return false">measure now</a> · walks the whole catalogue in the background`}</span></div>`;
  const opt=(id,value,list,save)=>`<select id="${id}" onchange="${esc(save)}">${list.map(([v,l])=>`<option value="${esc(v)}"${String(value)===String(v)?" selected":""}>${esc(l)}</option>`).join("")}</select>`;
  const mins=Math.max(15,Number(s.vod_index_mins)||15),readers=s.source_readers_per_root??2,tries=s.analysis_max_attempts??5;
  const paused=g&&g.paused;
  const ctl=`<div class="act-ctl"><button class="${paused?"":"pri"}"${activityBusy("pause:analysis")} onclick="activityPauseGroup('analysis',${!paused})">${paused?"Resume analysis":"Pause analysis"}</button>
    <label>Look for new files ${opt("act-an-every",mins,[["15","Every 15 min"],["60","Hourly"],["360","Every 6 h"],["1440","Daily"],...(["15","60","360","1440"].includes(String(mins))?[]:[[String(mins),`Every ${mins} min`]])],"activitySaveSetting({vod_index_mins:Number(this.value)},'Saved')")}</label>
    <label>Readers per library folder ${opt("act-an-readers",readers,[1,2,3,4,6,8].map(n=>[String(n),String(n)]),"activitySaveSetting({source_readers_per_root:Number(this.value)},'Saved')")}</label>
    <label>Give up after ${opt("act-an-tries",tries,[3,5,10,20].map(n=>[String(n),`${n} tries`]),"activitySaveSetting({analysis_max_attempts:Number(this.value)},'Saved')")}</label>
    <span style="flex:1"></span><a href="#/settings/analysis">All analysis settings →</a></div>`;
  const r=a.repairs,repairs=[];
  if(r&&r.reconcile.length)repairs.push(`<div class="act-cause" data-key="repair:reconcile"><span class="act-dot acc"></span><div class="b"><b>${esc(actPlural(r.reconcile.length,"queued request"))}${r.reconcileMore?"+":""} ${r.reconcile.length===1?"was":"were"} created for an older analysis engine</b><span>Moving them re-creates each request for the current engine. Nothing is deleted; finished results are untouched.</span></div>${activityIsOpen("review:reconcile")?"":`<button onclick="activityToggle('review:reconcile',true)">Review the ${esc(actNum(r.reconcile.length))}</button>`}</div>${activityRepairReviewHtml("reconcile",r)}`);
  if(r&&r.legacy.length)repairs.push(`<div class="act-cause" data-key="repair:legacy"><span class="act-dot acc"></span><div class="b"><b>${esc(actPlural(r.legacy.length,"older index","older indexes"))} stopped early</b><span>Indexing them again builds a complete index. Complete indexes are not replaced.</span></div>${activityIsOpen("review:legacy")?"":`<button onclick="activityToggle('review:legacy',true)">Review the ${esc(actNum(r.legacy.length))}</button>`}</div>${activityRepairReviewHtml("legacy",r)}`);
  return actLane("lane:analysis","Analysis",ACTIVITY_GROUP_BLURB.analysis,`<div class="act-pad">${head}</div>${ctl}`)
    +activityCausesHtml("analysis",o)
    +(repairs.length?actLane("lane:repairs","Repairs","Shown only when there is something to repair. Each says what it will change before it runs.",repairs.join("")):"");
}
function activityJobState(j){
  const expired=["running","cancelling"].includes(j.state)&&j.lease_expires_ms!=null&&j.lease_expires_ms<=(j.observed_at_ms||Date.now());
  if(expired)return actState("warn","Lease lapsed · recovering");
  if(j.blocked)return actState("warn","Blocked");
  if(j.state==="running")return actState("acc","Running");
  if(j.state==="cancelling")return actState("warn","Cancelling");
  if(j.state==="queued")return actState("",j.position?`Queued · ${activityOrdinal(j.position)}`:j.not_before_ms>Date.now()?"Waiting to retry":"Queued");
  if(j.state==="failed")return actState("bad",`Failed${j.failed_attempts?` · ${actPlural(j.failed_attempts,"try","tries")}`:""}`);
  if(j.state==="cancelled")return actState("","Cancelled");
  return actState("good","Done");
}
function activityOrdinal(n){const s=["th","st","nd","rd"],v=n%100;return n+(s[(v-20)%10]||s[v]||s[0]);}
// A progress row is this job's live progress only if it names this execution
// (job id and fence), comes from the node that holds the lease, was written
// within the last 30 s of the observation, and the lease is still live.
function activityJobProgressRow(j){
  const a=ACTIVITY_DATA.detail&&ACTIVITY_DATA.detail.analysis;
  if(!j||j.state!=="running"||!a||!Array.isArray(a.progress))return undefined;
  const now=Number.isFinite(a.now_ms)?a.now_ms:Date.now();
  if(Number.isFinite(j.lease_expires_ms)&&j.lease_expires_ms<=Date.now())return undefined;
  return a.progress.find(p=>p.durable_job_id===j.id&&p.durable_fence!=null&&p.durable_fence===j.fence
    &&(!j.owner_node_id||p.node_id===j.owner_node_id)
    &&Number.isFinite(p.updated_at_ms)&&Math.abs(now-p.updated_at_ms)<=30000);
}
function activityJobProgressHtml(j){
  const p=activityJobProgressRow(j);
  if(j.state==="running"&&p){
    const pct=p.total_bytes?Math.round(p.bytes_read/p.total_bytes*100):null;
    // Any job in the shared progress registry (matched by its durable id and
    // fence) shows here; one with a stage and no total reads "stage · elapsed".
    const elapsed=pct==null&&Number.isFinite(p.elapsed_ms)&&p.elapsed_ms>0?`${actSpan(p.elapsed_ms)} so far`:"";
    return actProgress(pct,[pct!=null?`${pct}%`:String(p.stage||"").replace(/_/g," "),elapsed,p.throughput_bps?`${fmtBytes(p.throughput_bps)}/s`:"",p.eta_ms!=null?`about ${actSpan(p.eta_ms)} left`:""].filter(Boolean).join(" · "));
  }
  const scan=j.state==="running"?activityScanFor(j):null;
  if(scan){const pr=scan.status.progress,pct=pr&&pr.found?Math.round(pr.processed/pr.found*100):null;
    return pct!=null?actProgress(pct,`${actNum(pr.processed)} of ${actNum(pr.found)} files`):`<div class="d">${esc(scan.status.phase==="enriching"?"Fetching metadata":"Finding files")}</div>`;}
  if(j.state==="running")return '<div class="d">Running · no progress reported</div>';
  if(j.state==="failed")return `<div class="d bad">${esc(analysisErrorInfo(j.error_code).title)}${j.owner_node_id?` on ${esc(activityNodeName(j.owner_node_id))}`:""}</div>`;
  if(j.state==="queued")return `<div class="d">${esc(j.reason||activityJobWaitText(j))}</div>`;
  return `<div class="d">${esc(j.updated_at_ms?`Finished ${actAgo(j.updated_at_ms)}`:"")}</div>`;
}
// A running library scan's own progress: the scan status of its library on
// the node that holds it (detail.nodes), so the row shows files done of found.
function activityScanFor(j){
  if(!/scan/.test(String(j.kind||""))||j.library_id==null)return null;
  const all=activityNodeWork(ACTIVITY_DATA.detail||{},"scans").filter(sc=>sc.library_id===j.library_id&&sc.status&&sc.status.running);
  return all.find(sc=>sc.node_id===j.owner_node_id)||all[0]||null;
}
function activityJobWaitText(j){
  if(j.not_before_ms>Date.now())return `Retrying at ${new Date(j.not_before_ms).toLocaleTimeString([], {hour:"numeric",minute:"2-digit"})}`;
  if(j.waiting_on){const w=String(j.waiting_on),i=w.indexOf(":"),detail=w.slice(i+1),k=w.slice(0,i);return ({full_scan:`Waiting for the full scan of ${detail}`,root_unreadable:`Waiting for a node that can read ${detail}`,queue_position:`Queue position ${detail}`})[k]||w;}
  if(j.target_node_id)return `Waiting for ${activityNodeName(j.target_node_id)}`;
  return "Waiting for a free slot";
}
function activityRequestedBy(j){
  const by=j.requested_by||(j.waiters&&j.waiters[0]&&j.waiters[0].consumer_kind)||j.trigger;
  return ({playback:"Playback",manual:"You",admin:"You",schedule:"Schedule",discovery:"Discovery",library:"Schedule"})[by]||(by?String(by).replace(/_/g," "):"—");
}
// Row actions follow the renderings: a running job offers Cancel; a queued one
// Move to front and Cancel; a blocked one Run on… and Cancel; a failed one
// Retry. The opened row's footer adds the rest (Run on… for any queued job,
// Retry on another node, Open title, Review library locations).
function activityJobActions(j,inDetail=false){
  const id=JSON.stringify(j.id),acts=[],cluster=activityClustered()&&Object.keys(activityNames()).length>1,busy=activityBusy("job:"+j.id);
  const queued=j.state==="queued";
  if(queued&&!j.blocked&&!j.front&&j.position!==1)acts.push(`<button${busy} onclick='activityJobFront(${esc(id)})'>Move to front</button>`);
  if(queued&&cluster&&!j.targeted&&(j.blocked||inDetail))acts.push(`<button${busy} onclick='activityChooseNode(${esc(JSON.stringify(j.refused_by||""))},node=>activityJobRunOn(${esc(id)},node))'>Run on…</button>`);
  if(["failed","cancelled"].includes(j.state)&&j.retry_supported){
    acts.push(`<button${busy} onclick='activityJobRetry(${esc(id)})'>Retry</button>`);
    if(inDetail&&cluster)acts.push(`<button${busy} onclick='activityChooseNode(${esc(JSON.stringify(j.owner_node_id||""))},node=>activityJobRetry(${esc(id)},node))'>Retry on another node</button>`);
  }
  if(inDetail&&j.blocked&&j.library_id!=null)acts.push('<a class="act-btn" href="#/settings/libraries">Review library locations</a>');
  if(["queued","running"].includes(j.state))acts.push(`<button${busy} onclick='activityJobCancel(${esc(id)})'>Cancel</button>`);
  if(inDetail&&j.item_id)acts.push(`<a class="ghost sm" href="#/item/${esc(j.item_id)}">Open title →</a>`);
  return acts.join(" ");
}
// Attempt outcomes and reasons in words. The stable code stays on the element
// as its title (and in Copy details), never as visible text.
const ACTIVITY_REFUSAL_CODES=new Set(["node_local_refusal","root_unreadable","source_unreadable"]);
const ACTIVITY_YIELD_REASONS={
  node_local_refusal:"This node couldn’t read the source",source_attestation_failed:"Couldn’t confirm the source file is the same",
  source_attestation_timeout:"Checking the source file took too long",awaiting_artifact_repair:"Waiting for damaged output to be repaired",
  cache_maintenance:"Waited for cache maintenance",source_changed:"The source file changed",
  foreground_preempted:"Gave way to someone pressing play",preempted:"Gave way to more urgent work",
  worker_interrupted:"Its worker was interrupted",worker_retired:"Its worker was replaced",
  source_registration_unavailable:"The source wasn’t registered yet",refit_interrupted:"Dolby Vision refit was interrupted",
  levels_preempted:"Gave way to playback while measuring levels",levels_source_interrupted:"Lost the source while measuring levels",
  title_interrupted:"Title pass was interrupted",title_source_interrupted:"Lost the source during the title pass",
  m7_fit_changed:"Dolby Vision fit changed; starting again",fel_recipe_pending:"Waiting for the Dolby Vision recipe",
  library_turn_limit:"Gave other libraries a turn",subtitle_admission_busy:"Subtitle work was full",
  reader_to_viewer:"Gave its reader to a viewer",node_draining:"Its node stopped taking new work",shutdown:"Its node was shutting down",paused:"Its group was paused"};
function activityAttemptRefused(a){return ACTIVITY_REFUSAL_CODES.has(a.yield_reason||a.error_code||"");}
/** @returns {{outcome:string,reason:string,code:string}} */
function activityAttemptWords(a,job){
  const code=String(a.yield_reason||a.error_code||"");
  if(activityAttemptRefused(a)){
    const own=job.blocked&&job.refused_by===a.node_id&&job.reason;
    // The job's reason names the path; the attempt says what this node could not do.
    const path=own&&String(job.reason).match(/can(?:’t|'t|not)? read (\S+?)\.?(?:\s|$)/);
    return {outcome:"Refused",reason:path?`Can’t read ${path[1]}`:"This node couldn’t read the source",code};
  }
  const outcome=({succeeded:"Succeeded",failed:"Failed",yielded:"Handed back",retry:"Failed · will retry",lease_expired:"Lease lapsed",cancelled:"Cancelled"})[a.outcome]||(a.outcome?String(a.outcome).replace(/_/g," "):"Running");
  if(a.outcome==="yielded")return {outcome,reason:ACTIVITY_YIELD_REASONS[code]||(code?code.replace(/_/g," "):"Reason not recorded"),code};
  if(code)return {outcome,reason:analysisErrorInfo(code).title,code};
  return {outcome,reason:["failed","retry"].includes(a.outcome)?"Reason not recorded":"—",code:""};
}
// The detail of any job: facts, the stage it is in, its attempt history, and
// the same controls as its row. Loaded on open and refreshed while open.
function activityJobDetailHtml(j){
  const cached=ACTIVITY_DATA.jobDetail.get(j.id),detail=cached&&cached.detail,job=detail&&detail.job||j;
  const attempts=detail?detail.attempts||[]:[];
  const p=activityJobProgressRow(job);
  const charged=job.failed_attempts||0,lost=job.abandoned_count||0;
  // A refusal is a node declining to start the work, not a try: it is counted
  // apart, and the yields that remain are hand-backs of work that had begun.
  const refused=attempts.filter(a=>activityAttemptRefused(a)).length,yields=Math.max(0,(job.yield_count||0)-refused);
  const tried=detail?attempts.length-refused:charged+yields+lost;
  const tries=`${tried} · ${[charged?`${charged} failed`:"",yields?actPlural(yields,"yield"):"",lost?actPlural(lost,"lost lease"):"",refused?`refused ${refused===1?"once":refused+" times"}`:""].filter(Boolean).join(", ")||(job.blocked?(job.refused_by?`${activityNodeName(job.refused_by)} can’t run it`:"not started"):"no failures")}`;
  const facts=actFacts([["Requested by",esc(activityRequestedBy(detail&&detail.waiters?{...job,waiters:detail.waiters}:job))],["Priority",esc(job.front?"Front of queue":({0:"Background",1:"Normal",2:"Manual",3:"Foreground"})[job.priority]||"Background")],["Runs on",esc(job.owner_node_id&&job.state==="running"?activityNodeName(job.owner_node_id):job.target_node_id?activityNodeName(job.target_node_id):"Any node")],["Since requested",esc(actSpan(job.age_ms??(Date.now()-job.created_at_ms)))],["Tries",esc(tries)],["Process",esc(p&&p.pid?`${p.program||"worker"} · pid ${p.pid}`:"—")]]);
  // Read and Speed only for work that reports bytes. The shared progress
  // registry sends zeros when a pass measures none (a Dolby Vision title scan
  // reports stage and elapsed time alone), so zero everywhere means no columns.
  const bytes=!!(p&&(Number(p.bytes_read)||Number(p.total_bytes)||Number(p.throughput_bps)));
  const stage=job.state==="running"&&p?actSection("Stage",String(p.stage||"").replace(/_/g," "),bytes?[["Stage","22%"],["Read","22%","mono"],["Speed","14%","mono"],["Elapsed","14%","mono"],["Time left","28%","mono"]]:[["Stage","44%"],["Elapsed","28%","mono"],["Time left","28%","mono"]],[[esc(String(p.stage||"").replace(/_/g," ")),...(bytes?[esc(p.total_bytes?`${fmtBytes(p.bytes_read)} of ${fmtBytes(p.total_bytes)}`:fmtBytes(p.bytes_read)||"—"),esc(p.throughput_bps?`${fmtBytes(p.throughput_bps)}/s`:"—")]:[]),esc(actSpan(p.elapsed_ms)),esc(p.eta_ms!=null?`about ${actSpan(p.eta_ms)}`:"—")]],"")
    :`<div class="act-dsec"><div class="act-dhead"><b>Stage</b><span>${esc(job.state==="queued"?(j.reason||activityJobWaitText(job)):job.state==="running"?"Running · no progress reported":job.state==="failed"?`Stopped after ${actPlural(charged,"try","tries")}`:job.state)}</span></div></div>`;
  const now=job.observed_at_ms||Date.now();
  const hist=attempts.slice().reverse().map(a=>{const w=activityAttemptWords(a,job);return [esc(activityNodeName(a.node_id)),esc(w.outcome),w.code?`<span title="${esc(w.code)}">${esc(w.reason)}</span>`:esc(w.reason),esc(actClock(a.started_at_ms)),esc(actSpan((a.finished_at_ms??now)-a.started_at_ms))];});
  const history=actSection("History",detail?actPlural(hist.length,"attempt"):(cached&&cached.error?"unavailable":"loading…"),[["Node","14%"],["Outcome","16%"],["Reason","36%"],["Started","18%","mono"],["Elapsed","16%","mono"]],hist,cached&&cached.error?`Could not load: ${cached.error}`:"No attempts yet.");
  const note=yields&&!charged?"A yield hands work back without counting as a failure.":job.state==="failed"&&job.error_code?analysisErrorInfo(job.error_code).next:"";
  return actBox(facts+stage+history+actFoot(note,activityJobActions(job,true)));
}
function activityWorkRowHtml(j){
  const key="job:"+j.id,open=activityIsOpen(key),sel=ACTIVITY_UI.selected.has(j.id),cluster=activityClustered();
  const where=j.state==="running"||["failed","cancelled"].includes(j.state)?(j.owner_node_id?`${esc(activityNodeName(j.owner_node_id))}${j.state!=="running"?'<div class="d">last tried</div>':""}`:"—"):j.target_node_id?esc(activityNodeName(j.target_node_id)):cluster?`Any node${j.refused_by?`<div class="d">${esc(activityNodeName(j.refused_by))} can’t read it</div>`:""}`:"This server";
  const by=activityRequestedBy(j);
  return `<tr class="nrow${sel?" sel":""}" data-key="${esc(key)}" data-row-key="${esc(j.id)}" data-open-key="${esc(key)}" onclick='activityRowClick(event,${esc(JSON.stringify(key))})'><td><input type="checkbox"${sel?" checked":""} aria-label="Select ${esc(j.title||activityKindLabel(j.kind))}" onchange='activitySelect(${esc(JSON.stringify(j.id))},this.checked)'></td><td>${activityChevron(key)}</td><td><div class="t">${esc(j.title||activityKindLabel(j.kind))}</div><div class="d">${esc([activityGroupLabel(j.group),activityKindLabel(j.kind)].join(" · "))}</div></td><td>${activityJobState(j)}</td><td>${where}</td><td>${activityJobProgressHtml(j)}</td><td>${esc(by)}<div class="d">${esc(actAgo(j.created_at_ms))}</div></td><td class="act-racts">${activityJobActions(j)}</td></tr><tr class="drawer" data-key="det:${esc(key)}"${open?"":" hidden"}><td colspan="8">${open?activityJobDetailHtml(j):""}</td></tr>`;
}
function activityWorkTableHtml(o){
  const w=ACTIVITY_UI.work,page=ACTIVITY_DATA.work,names=activityNames(),group=w.group;
  const gs=o?o.groups.filter(g=>group==="all"||g.id===group):[],sum=k=>gs.reduce((n,g)=>n+(g[k]||0),0);
  const segs=[["active","Active",sum("running")+sum("queued")],["running","Running",sum("running")],["queued","Queued",sum("queued")],["blocked","Blocked",sum("blocked")],["failed","Failed",sum("failed_24h")],["finished","Finished",null]];
  const rowsAll=(page&&page.jobs)||[];
  const held=activityHeld("work",rowsAll,j=>j.id);
  const selected=rowsAll.filter(j=>ACTIVITY_UI.selected.has(j.id));
  const bulk=selected.length?`<div class="act-bulk" data-key="bulk"><b>${selected.length} selected</b><button onclick="activityBulk('cancel')">Cancel</button><button onclick="activityBulk('front')">Move to front</button><button onclick="activityBulk('retry')">Retry</button><button class="quiet" onclick="ACTIVITY_UI.selected.clear();activityRepaint()">Clear</button><span class="muted">Actions that don’t apply to a selected row are skipped and listed.</span></div>`:"";
  const total=page?(page.total??null):null;
  const body=ACTIVITY_DATA.workError&&!page?`<tr><td colspan="8" class="bad">${esc(ACTIVITY_DATA.workError)}</td></tr>`:!page?'<tr><td colspan="8" class="muted">Reading the queue…</td></tr>'
    :held.rows.length?held.rows.map(activityWorkRowHtml).join(""):`<tr><td colspan="8" class="muted">Nothing ${w.state==="all"||w.state==="active"?"":esc(w.state)+" "}${group==="all"?"":`in ${esc(activityGroupLabel(group))} `}matches.</td></tr>`;
  const nodeSel=activityClustered()?`<select aria-label="Node" onchange="activityWorkSet({node:this.value})"><option value=""${w.node?"":" selected"}>Any node</option>${Object.keys(names).map(id=>`<option value="${esc(id)}"${w.node===id?" selected":""}>${esc(nodeLabel(names,id))}</option>`).join("")}</select>`:"";
  const bySel=`<select aria-label="Requested by" onchange="activityWorkSet({by:this.value})">${[["","Anyone"],["playback","Playback"],["manual","You"],["schedule","Schedule"],["discovery","Discovery"]].map(([v,l])=>`<option value="${v}"${w.by===v?" selected":""}>${l}</option>`).join("")}</select>`;
  const filtered=w.by?held.rows.filter(j=>(j.requested_by||"")===w.by).length:held.rows.length;
  return `<section class="act-lane" style="margin:0" data-key="lane:table"><div class="act-toolbar"><div class="act-seg">${segs.map(([id,label,n])=>`<button aria-pressed="${w.state===id}" onclick='activityWorkSet({state:${esc(JSON.stringify(id))}})'>${esc(label)}${n!=null&&o?` ${esc(actNum(n))}`:""}</button>`).join("")}</div><input type="search" aria-label="Search work by title, file or job ID" placeholder="Search title, file or job id" value="${esc(w.q)}" style="flex:1;min-width:70px" oninput="activityWorkSearch(this.value)">${nodeSel}${bySel}${actXall()}</div>
    ${bulk}${activityNewMarker("work",held.fresh)}<table class="act-ntable"><thead><tr><th style="width:34px"></th><th style="width:30px"></th><th style="width:20%">Work</th><th style="width:12%">State</th><th style="width:10%">Where</th><th>Progress or what it’s waiting on</th><th style="width:10%">Requested by</th><th style="width:17%"></th></tr></thead><tbody ${activityHoldAttrs("work")}>${body}</tbody></table>
    <div class="act-toolbar" style="border-top:1px solid var(--line);border-bottom:0"><span class="muted" style="font-size:12.5px">Showing ${esc(actNum(filtered))}${total!=null?` of ${esc(actNum(total))}`:""} · ${w.state==="finished"?"newest first":"sorted by what runs next"} · click a row to open it${ACTIVITY_DATA.workError&&page?` · refresh failed: ${esc(ACTIVITY_DATA.workError)}`:""}</span><span style="flex:1"></span>${page&&page.next_cursor&&w.limit<ACTIVITY_WORK_MAX?'<button onclick="activityWorkMore()">Load more</button>':page&&page.next_cursor?'<span class="muted" style="font-size:12.5px">Search or filter to find the rest</span>':""}</div></section>`;
}
function activityWorkHtml(){
  const o=ACTIVITY_DATA.overview,group=ACTIVITY_UI.work.group;
  const head=group==="all"?activityWorkTilesHtml(o)+activityAllControlHtml(o):group==="analysis"?activityAnalysisHeaderHtml(o):activityWorkTilesHtml(o)+activityGroupHeaderHtml(group,o);
  const reads=group==="all"||group==="dv"?activityDiskReadsHtml():"";
  return `<div>${activityGroupBarHtml(o)}${ACTIVITY_DATA.overviewError?`<p class="muted" role="status">Queue counts unavailable: ${esc(ACTIVITY_DATA.overviewError)}</p>`:""}${reads}${head}${activityWorkTableHtml(o)}</div>`;
}
// The Now lane's row for one running job: the same facts as its Work row.
function activityJobLaneRow(j){
  return actRow({key:"job:"+j.id,icon:"work",t:j.title||activityKindLabel(j.kind),d:`${activityGroupLabel(j.group)} · ${activityKindLabel(j.kind)}${j.requested_by?` · requested by ${activityRequestedBy(j).toLowerCase()}`:""}`,
    mid:activityJobProgressHtml(j),where:actNode(activityNodeName(j.owner_node_id)),state:activityJobState(j),acts:activityAdmin()&&["queued","running"].includes(j.state)?`<button${activityBusy("job:"+j.id)} onclick='activityJobCancel(${esc(JSON.stringify(j.id))})'>Cancel</button>`:"",det:()=>activityJobDetailHtml(j)});
}

// ---- background disk reads --------------------------------------------------
// Background work that reads whole titles, beside the disk it reads: what is
// running and how far it got (a generation scan resumes at its next span), and
// the disks a node is leaving alone after a read on them starved. Each node
// reports its own (`nodes[id].disk_work`); the tally is the cluster's.
const ACTIVITY_DISK_ICONS={
  sun:'<svg viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.5"><circle cx="8" cy="8" r="3"/><path d="M8 1.5v1.5M8 13v1.5M1.5 8H3M13 8h1.5M3.4 3.4l1 1M11.6 11.6l1 1M3.4 12.6l1-1M11.6 4.4l1-1"/></svg>',
  disk:'<svg viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.5"><ellipse cx="8" cy="4" rx="5.5" ry="2"/><path d="M2.5 4v8c0 1.1 2.5 2 5.5 2s5.5-.9 5.5-2V4M2.5 8c0 1.1 2.5 2 5.5 2s5.5-.9 5.5-2"/></svg>',
  stop:'<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="4" y="4" width="8" height="8" rx="1" fill="currentColor"/></svg>',
};
function activityDiskWork(){
  const nodes=(ACTIVITY_DATA.detail||{}).nodes||{};
  return Object.keys(nodes).filter(id=>nodes[id]&&nodes[id].disk_work&&activityInScope(id)).map(id=>({node:id,work:nodes[id].disk_work}));
}
// "nas:/20T" reads as "20T": the export's last segment is what people call it.
function activityDiskName(source){
  const s=String(source||"").replace(/\/+$/,"");
  const i=Math.max(s.lastIndexOf("/"),s.lastIndexOf(":"));
  return i>=0&&i<s.length-1?s.slice(i+1):s||"its disk";
}
function activityDiskReading(source){
  for(const {work} of activityDiskWork()){const r=(work.disks||[]).find(d=>d.source===source);if(r)return r;}
  return null;
}
function actRate(bps){
  const n=Number(bps)||0;
  return n>=1e9?`${(n/1e9).toFixed(1)} GB/s`:n>=1e6?`${Math.round(n/1e6)} MB/s`:n>=1e3?`${Math.round(n/1e3)} KB/s`:`${n} B/s`;
}
// Why a disk is being left alone, in people's words.
function activityDiskWhy(why){
  const s=String(why||""),secs=/no output for (\d+) seconds/.exec(s);
  if(secs)return `the disk is slow (no progress for ${secs[1]} s)`;
  if(/ceiling/.test(s))return "the disk is slow (a read ran past its time limit)";
  if(/pixel read stalled/.test(s))return "the disk is slow (the picture read stalled)";
  return "the disk is slow";
}
function activityRetryDisk(node,disk){
  return activityAct(`disk:${node}:${disk}`,"Reading the disk again",()=>api("/activity/disks/retry",{method:"POST",body:{node_id:node||null,disk}}));
}
function activityDiskTallyHtml(){
  const c=(ACTIVITY_DATA.detail||{}).hdr10plus_generation;
  if(!c)return "";
  const waiting=Number(c.waiting_on_storage)||0;
  return `<span class="muted">${esc(actNum(c.scanned))} scanned · ${waiting?`<span class="warn-t">${esc(actNum(waiting))} waiting on storage</span>`:"0 waiting on storage"} · ${esc(actNum(c.failed))} failed</span>`;
}
function activityDiskRunningRow(node,scan){
  const spans=Number(scan.spans)||0,done=Number(scan.spans_done)||0;
  const picture=scan.step==="pixels";
  const where=spans?(picture?`all ${actNum(spans)} spans read · reading pictures`:`span ${actNum(Math.min(done+1,spans))} of ${actNum(spans)}`):"starting";
  const resumed=Number(scan.resumed_from)>0?` <span class="muted">· resumed from span ${esc(actNum(Number(scan.resumed_from)+1))}</span>`:"";
  const pct=spans?Math.round(100*(picture?1:done/spans)):0;
  const reading=activityDiskReading(scan.disk);
  const disk=`${ACTIVITY_DISK_ICONS.disk}${esc(activityDiskName(scan.disk))}${reading?` · reading ${esc(actRate(reading.read_bytes_per_s))}`:""}`;
  const stop=activityAdmin()&&scan.job_id?`<button${activityBusy("job:"+scan.job_id)} onclick='activityJobCancel(${esc(JSON.stringify(scan.job_id))})'>${ACTIVITY_DISK_ICONS.stop} Stop</button>`:"";
  return `<div class="act-dr-row" data-key="dr:run:${esc(node)}">${ACTIVITY_DISK_ICONS.sun}<div class="b">
    <div class="h"><b>HDR10+ generation</b><span class="muted">Running on ${esc(activityNodeName(node)||"this server")}</span></div>
    <div class="l el">${esc(scan.title||"A Dolby Vision title")} · ${esc(where)}${resumed}</div>
    <div class="act-bar"><i style="width:${pct}%"></i></div>
    <div class="f"><span class="muted dk">${disk}</span>${activityDiskTallyHtml()}</div></div>
    <div class="acts">${stop}</div></div>`;
}
function activityDiskWaitRow(node,wait){
  const retry=`<button${activityBusy(`disk:${node}:${wait.disk}`)} onclick='activityRetryDisk(${esc(JSON.stringify(node))},${esc(JSON.stringify(wait.disk))})'>Retry now</button>`;
  const stop=`<button${activityBusy("pause:dv")} onclick="activityPauseGroup('dv',true)">${ACTIVITY_DISK_ICONS.stop} Stop</button>`;
  return `<div class="act-dr-row" data-key="dr:wait:${esc(node)}:${esc(wait.disk)}">${ACTIVITY_DISK_ICONS.sun}<div class="b">
    <div class="h"><b>HDR10+ generation</b><span class="warn-t sm">Paused</span></div>
    <div class="l warn-t">Waiting for ${esc(activityDiskName(wait.disk))} — ${esc(activityDiskWhy(wait.why))}.</div>
    <div class="muted sm">Retrying at ${esc(new Date(wait.retry_at_ms).toLocaleTimeString([],{hour:"numeric",minute:"2-digit"}))} · no title is marked failed</div></div>
    <div class="acts">${activityAdmin()?retry+stop:""}</div></div>`;
}
function activityDiskReadsHtml(){
  const rows=[];
  for(const {node,work} of activityDiskWork()){
    if(work.scan)rows.push(activityDiskRunningRow(node,work.scan));
    for(const wait of work.waits||[])rows.push(activityDiskWaitRow(node,wait));
  }
  return rows.length?`<section class="act-dr" data-key="lane:disk-reads">${rows.join("")}</section>`:"";
}

// ---- Activity › Disks -------------------------------------------------------
// One row a disk: a storage domain (the roots mapped to one physical disk or
// pool) or an unmapped library root. Background reads are leases counted
// against the row's reader limit; playback is never counted and always goes
// first. The NFS export under the row says how the disk is answering.
const ACTIVITY_DISKS={domains:null,at:0,busy:false};
async function activityLoadDomains(){
  if(ACTIVITY_DISKS.busy||Date.now()-ACTIVITY_DISKS.at<60000)return;
  ACTIVITY_DISKS.busy=true;
  try{const r=await api("/cluster/work/storage-domains");ACTIVITY_DISKS.domains=r.mappings||[];ACTIVITY_DISKS.at=Date.now();}
  catch{ACTIVITY_DISKS.domains=ACTIVITY_DISKS.domains||[];ACTIVITY_DISKS.at=Date.now();}
  finally{ACTIVITY_DISKS.busy=false;activityRepaint();}
}
function activityKindWords(kind){
  return ({hdr10plus_generation:"HDR10+ generation",dv_levels_scan:"Dolby Vision levels",dv_title_scan:"Dolby Vision title scan",dv_refit:"Dolby Vision curve fit",library_scan:"Library scan",fragment_index_build:"Media index",media_probe:"Probe",transcode_prepare:"Pre-transcode"})[kind]||activityKindLabel(kind).replace(/^./,c=>c.toUpperCase());
}
// The export under a path: the reading whose mount point holds it, longest first.
function activityExportFor(path){
  let best=null;
  for(const {work} of activityDiskWork())for(const r of work.disks||[]){
    const m=String(r.mount_point||"");
    if(m&&(path===m||String(path).startsWith(m.replace(/\/$/,"")+"/"))&&(!best||m.length>best.mount_point.length))best=r;
  }
  return best;
}
function activityDiskRowHtml(key,name,sub,holders,used,limit,playback,reading){
  const pressure=reading&&reading.pressure!=="ok"?`<span class="${reading.pressure==="saturated"?"bad-t":"warn-t"}">${reading.pressure==="saturated"?"saturated":"slow"}${reading.read_ms!=null?` · reads take ${esc(actNum(reading.read_ms))} ms`:""}</span>`:"";
  const reads=holders.length?holders.map(h=>`${esc(activityKindWords(h.origin_job_kind||h.kind))}${h.origin_node_id?` on ${esc(activityNodeName(h.origin_node_id))}`:""}`).join(", "):"";
  const waits=reading?activityDiskWork().reduce((n,{work})=>n+(work.waits||[]).filter(w=>w.disk===reading.source).length,0):0;
  const second=[waits?`<span class="warn-t">${esc(actPlural(waits,"server"))} waiting</span>`:"",pressure,playback?`yields to ${esc(actPlural(playback,"playback stream"))}`:""].filter(Boolean).join(" · ");
  const pct=limit?Math.min(100,Math.round(100*used/limit)):0;
  return `<div class="act-dk-row" data-key="${esc(key)}">${ACTIVITY_DISK_ICONS.disk}
    <div class="n"><b class="el">${esc(name)}</b><div class="muted el">${esc(sub)}</div></div>
    <div class="r">${reads?`<div class="el">${reads}</div>`:`<span class="muted">Idle</span>`}${second?`<div class="muted el">${second}</div>`:""}</div>
    <div class="u"><div class="${used?"":"muted"}">${limit?`${esc(actNum(used))} of ${esc(actNum(limit))}`:`${esc(actNum(used))} · no limit`}</div><div class="act-bar"><i style="width:${pct}%"></i></div></div></div>`;
}
function activityDisksHtml(){
  const a=(ACTIVITY_DATA.detail||{}).analysis||{},cap=a.source_capacity,holders=(a.source_io_holders||[]).filter(h=>h.counts_against&&h.counts_against!=="none");
  if(!cap)return `<div class="empty">Disk use is not available${a.available===false?": analysis status could not be read":""}.</div>`;
  activityLoadDomains();
  const mappings=ACTIVITY_DISKS.domains||[],mapped=new Map(mappings.map(m=>[`${m.library_id}\u0000${m.root_path}`,m.domain_id]));
  const rows=[];
  for(const d of cap.domains||[]){
    const roots=(cap.roots||[]).filter(r=>mapped.get(`${r.library_id}\u0000${r.root_path}`)===d.domain_id);
    const reading=roots.map(r=>activityExportFor(r.root_path)).find(Boolean)||null;
    const sub=[reading?reading.source:"",roots.length?actPlural(roots.length,"library root"):""].filter(Boolean).join(" · ");
    const playback=roots.reduce((n,r)=>n+(Number(r.playback)||0),0);
    rows.push(activityDiskRowHtml(`disk:domain:${d.domain_id}`,d.domain_id,sub,holders.filter(h=>h.resource_key===`source_io:${d.domain_id}`),Number(d.maintenance)||0,d.readers==null?null:Number(d.readers),playback,reading));
  }
  for(const r of cap.roots||[]){
    if(mapped.has(`${r.library_id}\u0000${r.root_path}`))continue;
    const reading=activityExportFor(r.root_path);
    rows.push(activityDiskRowHtml(`disk:root:${r.root_id}`,activityDiskName(r.root_path)||r.library_name,[reading?reading.source:r.root_path,r.library_name].filter(Boolean).join(" · "),holders.filter(h=>h.resource_key===`source_io:root/${r.root_id}`),Number(r.maintenance)||0,Number(r.readers)||0,Number(r.playback)||0,reading));
  }
  const head=`<div class="act-dk-row hd muted"><span></span><span>Disk</span><span>Background reads</span><span style="text-align:right">In use</span></div>`;
  const note=`Background reads per disk follow <a href="#/settings/system">Settings › Source readers</a>: ${esc(actPlural(Number(cap.per_root)||0,"read"))} a library root unless a storage domain sets its own. Playback always goes first.`;
  return `<section class="act-dk" data-key="lane:disks">${head}${rows.length?rows.join(""):`<div class="act-idle">No library roots yet.</div>`}</section><p class="muted act-dk-note">${note}</p>`;
}
