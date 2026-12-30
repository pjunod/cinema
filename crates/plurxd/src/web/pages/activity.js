"use strict";
// ---- Activity page --------------------------------------------------------
// Answers, in order: is anything wrong, who is being served, what is the server
// working on and when will it be done, and what can I do about any of it. Four
// tabs — Now, Work, Starts, Nodes ("Server" when standalone) — share one row
// shape and one in-place detail block (pages/activity-ui.js). The page is
// painted by morphing, never rebuilt: a refresh changes numbers, not the view.
// The approved renderings: docs/mockups/activity-redesign.html.
const ACTIVITY_DATA={
  detail:null,detailAt:0,detailError:null,detailBusy:false,
  overview:null,overviewAt:0,overviewError:null,overviewBusy:false,
  work:null,workAt:0,workError:null,workBusy:false,workKey:"",
  starts:null,startsAt:0,startsError:null,startsBusy:false,
  recEvents:new Map(),jobDetail:new Map(),causeRequests:new Map(),
  acting:new Set(),
};
const ACTIVITY_TAB_IDS=["now","work","starts","nodes","disks"];
// Bumped on sign-out. A read or a batch started under an older value belongs to
// the previous account: it stores nothing and releases no busy flag of the new one.
let ACTIVITY_EPOCH=0;

async function viewActivity(generation=++PAGE_RENDER_GENERATION){
  layoutChrome("activity",'<div id="activity-root"></div>');
  setPagePhase("#/activity",generation,"shell");
  // What this page load already read paints at once; the fresh read follows.
  activityRepaint();
  if(ACTIVITY_DATA.detail)setPagePhase("#/activity",generation,"content");
  await activityPoll(generation,true);
  if(generation!==PAGE_RENDER_GENERATION||location.hash!=="#/activity")return;
  setPagePhase("#/activity",generation,"content");setPagePhase("#/activity",generation,"settled");
  setPageTimer(()=>{if(!ACTIVITY_UI.paused)activityPoll(generation,false);},3000,generation);
}
// Old and deep addresses land on #/activity with the view they name: one job
// (#/activity/jobs/<id>) opens Work with that job; the retired analysis page
// (#/analysis) and #/activity/analysis open Work › Analysis.
function normalizeActivityJobRoute(route){
  const match=/^#\/activity\/jobs\/([a-zA-Z0-9_-]{1,128})$/.exec(route);
  if(match)activityFocusJob(match[1]);
  else if(route==="#/analysis"||route==="#/activity/analysis"){ACTIVITY_UI.tab="work";Object.assign(ACTIVITY_UI.work,{group:"analysis",state:"active",node:"",by:"",q:"",cause:null});}
  else return route;
  history.replaceState(history.state,"","#/activity");
  return "#/activity";
}
// One job, found and opened in Work: every link to a job row lands here.
function activityFocusJob(id){
  ACTIVITY_UI.tab="work";
  Object.assign(ACTIVITY_UI.work,{group:"all",state:"all",node:"",by:"",q:id,cause:null,limit:50});
  ACTIVITY_UI.open.add("job:"+id);
}
function activityOpenJob(id){activityFocusJob(id);ACTIVITY_DATA.workAt=0;activitySetTab("work");}
// Sign-out: nothing of one account's view or data may paint for the next.
function resetActivityWork(){
  ACTIVITY_EPOCH++;
  Object.assign(ACTIVITY_UI,{tab:"now",scope:"",paused:false});
  ACTIVITY_UI.open.clear();ACTIVITY_UI.selected.clear();ACTIVITY_UI.frozen.clear();ACTIVITY_UI.more.clear();ACTIVITY_UI.reassign=false;
  Object.assign(ACTIVITY_UI.work,{group:"all",state:"active",node:"",by:"",q:"",cause:null,limit:50});
  Object.assign(ACTIVITY_UI.starts,{outcome:"all",slow:false,q:"",route:"",node:""});
  Object.assign(ACTIVITY_DATA,{detail:null,detailAt:0,detailError:null,overview:null,overviewAt:0,overviewError:null,work:null,workAt:0,workError:null,workKey:"",starts:null,startsAt:0,startsError:null,detailBusy:false,overviewBusy:false,workBusy:false,startsBusy:false});
  ACTIVITY_DATA.recEvents.clear();ACTIVITY_DATA.jobDetail.clear();ACTIVITY_DATA.causeRequests.clear();ACTIVITY_DATA.acting.clear();
  Object.assign(ACTIVITY_ANALYSIS,{settings:null,settingsAt:0,coverage:null,coverageAt:0,repairs:null,repairsAt:0,busy:false});
  Object.assign(ACTIVITY_CLUSTER,{status:null,at:0,busy:false,error:null});
  Object.assign(ACTIVITY_STARTS,{cursor:null,history:[]});ACTIVITY_STARTS.epoch++;
  ACTIVITY_SNAPSHOT=null;
}
function activityAdmin(){return !!(ME&&ME.is_admin);}
function activityClustered(d=ACTIVITY_DATA.detail||{}){return d.clustered??(Array.isArray(d.activity_nodes)||d.node_hostnames!=null);}
function activityNames(){return (ACTIVITY_DATA.detail&&ACTIVITY_DATA.detail.node_hostnames)||(ACTIVITY_DATA.overview&&ACTIVITY_DATA.overview.node_hostnames)||{};}
// The machine a row names: its roster name, or its id where the roster has
// none for it. A standalone server has one machine and no roster, so there is
// nothing to tell apart and the answer is "": callers print nothing, or say
// "This server" where a sentence needs a place.
function activityNodeName(id){return id&&activityClustered()?nodeLabel(activityNames(),id):"";}
// " on lab3" for the end of a sentence, or nothing where no node is named.
function activityOnNode(id){const name=activityNodeName(id);return name?` on ${name}`:"";}
function activityLocalNode(){const d=ACTIVITY_DATA.detail||{};return d.local_node_id||d.retained_output_node||"";}
// How the page names the machine it is describing: a standalone install is one
// server, never a node of a cluster it is not in.
function activityPlace(){return activityClustered()?"this node":"this server";}
// A sentence written for a cluster, said of a standalone server.
function activityPlaceWords(text){
  if(activityClustered())return text;
  return String(text).replace(/\bThis node\b/g,"This server").replace(/\bthis node\b/g,"this server").replace(/\bIts node\b/g,"The server").replace(/\bits node\b/g,"the server");
}
// A group's switch has three states. Before the server sends `state`, its
// `paused` boolean is the whole answer.
function activityGroupState(g){return !g?"":g.state||(g.paused?"paused":"running");}
// All background work has its own switch (state_all); a group's state is only
// its own switch, so a group runs only when both say running.
function activityAllState(o){return !o?"":o.state_all||(o.paused_all?"paused":o.draining_all?"draining":"running");}
// While a group, or all work, drains, the server declines retries (409
// group_draining), so no Retry is offered.
function activityDraining(group){
  const o=ACTIVITY_DATA.overview;if(!o)return false;
  return activityAllState(o)==="draining"||activityGroupState((o.groups||[]).find(g=>g.id===group))==="draining";
}
// Said beside a group's own switch when all background work is not running.
function activityAllNote(o){const all=activityAllState(o);return all&&all!=="running"?`All background work is ${all}.`:"";}

// ---- polling ----------------------------------------------------------------
// One timer. Each source has its own busy flag so a slow cluster read never
// stacks requests or holds the others up. Errors keep the last observation and
// say so; nothing is blanked.
async function activityPoll(generation,first){
  const jobs=[activityLoadDetail(generation)];
  if(activityAdmin()){
    jobs.push(activityLoadOverview(generation));
    if(ACTIVITY_UI.tab==="work")jobs.push(activityLoadWork(generation,first));
    if(ACTIVITY_UI.tab==="starts"&&(first||Date.now()-ACTIVITY_DATA.startsAt>10000))jobs.push(activityLoadStarts(generation));
  }
  for(const key of ACTIVITY_UI.open){
    const rec=activityRecKeyId(key);
    if(rec!=null)jobs.push(activityLoadRecEvents(rec,generation));
    else if(key.startsWith("job:"))jobs.push(activityLoadJob(key.slice(4),generation));
    else if(activityCauseRequestsCode(key))jobs.push(activityLoadCauseRequests(activityCauseRequestsCode(key),generation));
  }
  await Promise.all(jobs);
}
function activityCurrent(generation){return generation===PAGE_RENDER_GENERATION&&location.hash==="#/activity";}
async function activityLoadDetail(generation){
  const s=ACTIVITY_DATA,epoch=ACTIVITY_EPOCH;if(s.detailBusy||document.visibilityState==="hidden")return;
  s.detailBusy=true;ACTIVITY_DETAIL_BUSY=generation;
  try{
    const d=await api("/activity/detail");
    if(epoch!==ACTIVITY_EPOCH||!activityCurrent(generation))return;
    s.detail=d;s.detailAt=Date.now();s.detailError=null;ACTIVITY_SNAPSHOT=d;
    // A missing or unreadable DVR overview is unknown, not "nothing recording":
    // the strip and the Recording lane say so (activityDvrUnknown).
    ACTIVITY_DVR.error=null;
    if(!d.dvr){ACTIVITY_DVR.rows=[];ACTIVITY_DVR.error="the server did not report recordings";}
    else try{dvrSetOverview(d.dvr);ACTIVITY_DVR.rows=d.dvr.active||[];}
    catch(e){ACTIVITY_DVR.rows=[];ACTIVITY_DVR.error=e.message||String(e);}
    ACTIVITY_DVR.loaded=true;
    activityPaintPill();
    loadDvrRecent(generation);
  }catch(e){if(e&&e.status===401)return;if(epoch===ACTIVITY_EPOCH&&activityCurrent(generation)){s.detailError=e.message||String(e);activityPaintPill();}}
  finally{if(epoch===ACTIVITY_EPOCH){s.detailBusy=false;ACTIVITY_DETAIL_BUSY=0;activityRepaint();}}
}
// Recordings and Live TV ask Activity to refresh after acting on a capture.
function renderActivityBody(generation=PAGE_RENDER_GENERATION){return activityLoadDetail(generation);}
function paintDvrHost(){if(location.hash==="#/activity")activityRepaint();else paintRecordingsPage();}
function openDvrActivity(id){ACTIVITY_UI.tab="now";ACTIVITY_UI.open.add("rec:"+id);if(location.hash==="#/activity")activityRepaint();else location.hash="#/activity";}
function dvrDetailRoute(){return location.hash.startsWith("#/recordings");}
async function activityLoadOverview(generation){
  const s=ACTIVITY_DATA,epoch=ACTIVITY_EPOCH;if(s.overviewBusy)return;
  s.overviewBusy=true;
  try{const o=await api("/cluster/jobs/overview");if(epoch!==ACTIVITY_EPOCH||!activityCurrent(generation))return;s.overview=o;s.overviewAt=Date.now();s.overviewError=null;activityPaintPill();}
  catch(e){if(epoch===ACTIVITY_EPOCH&&activityCurrent(generation)){s.overviewError=e.message||String(e);activityPaintPill();}}
  finally{if(epoch===ACTIVITY_EPOCH){s.overviewBusy=false;activityRepaint();}}
}
// A recording's timeline is read for a live capture (rec:<id>) and for one that
// just finished (recdone:<id>) alike.
function activityRecKeyId(key){const m=/^rec(?:done)?:(.+)$/.exec(key);return m?m[1]:null;}
// The newest 50 events, then one older page of 100 for each "Load older
// events" asked for on this recording during this page load.
async function activityLoadRecEvents(id,generation,force=false){
  const cached=ACTIVITY_DATA.recEvents.get(id);
  if(cached&&(cached.busy||!force&&Date.now()-cached.at<15000))return;
  ACTIVITY_DATA.recEvents.set(id,{...(cached||{rows:[]}),busy:true,at:cached?cached.at:0});
  // A response that arrives after sign-out belongs to the old session: store nothing.
  const epoch=ACTIVITY_EPOCH,path=`/dvr/recordings/${encodeURIComponent(id)}/events`;
  try{
    let page=await api(`${path}?limit=50`),rows=page.rows||[];
    for(let i=1;i<(ACTIVITY_UI.more.get(id)||1)&&page.next&&epoch===ACTIVITY_EPOCH;i++){
      page=await api(`${path}?limit=100&before=${encodeURIComponent(page.next)}`);
      const seen=new Set(rows.map(e=>e.event_id??e.sequence));
      rows=rows.concat((page.rows||[]).filter(e=>!seen.has(e.event_id??e.sequence)));
    }
    if(epoch!==ACTIVITY_EPOCH)return;
    if(!activityCurrent(generation)){const c=ACTIVITY_DATA.recEvents.get(id);if(c)c.busy=false;return;}
    ACTIVITY_DATA.recEvents.set(id,{rows,next:page.next||null,at:Date.now(),busy:false});
  }catch(e){if(epoch===ACTIVITY_EPOCH)ACTIVITY_DATA.recEvents.set(id,{rows:cached?cached.rows:[],next:cached?cached.next:null,error:e.message,at:Date.now(),busy:false});}
  finally{if(epoch===ACTIVITY_EPOCH)activityRepaint();}
}
function activityRecOlder(id){
  ACTIVITY_UI.more.set(String(id),(ACTIVITY_UI.more.get(String(id))||1)+1);
  return activityLoadRecEvents(String(id),PAGE_RENDER_GENERATION,true);
}
async function activityLoadJob(id,generation){
  const cached=ACTIVITY_DATA.jobDetail.get(id);
  if(cached&&(cached.busy||Date.now()-cached.at<5000))return;
  ACTIVITY_DATA.jobDetail.set(id,{...(cached||{}),busy:true,at:cached?cached.at:0});
  const epoch=ACTIVITY_EPOCH;
  try{
    const detail=await api(`/cluster/jobs/${encodeURIComponent(id)}`);
    if(epoch!==ACTIVITY_EPOCH||!activityCurrent(generation))return;
    ACTIVITY_DATA.jobDetail.set(id,{detail,at:Date.now(),busy:false});
  }catch(e){if(epoch===ACTIVITY_EPOCH)ACTIVITY_DATA.jobDetail.set(id,{detail:cached&&cached.detail,error:e.message,at:Date.now(),busy:false});}
  finally{if(epoch===ACTIVITY_EPOCH)activityRepaint();}
}

// The failed analysis requests behind a cause that has no job rows: requests
// that never had a job are not in the Work list, so the cause lists them in
// place. The key is the one the cause opens under, on Now (attn:cause:…) or in
// Work's "Failed, by cause" (cause-requests:…); only analysis has such causes.
function activityCauseRequestsCode(key){const m=/^(?:attn:cause|cause-requests):analysis:(.+)$/.exec(key);return m?m[1]:null;}
// One page of the failed requests the overview counts under its request-only
// causes (the analysis history's `counted` filter: the same rule, so the list
// holds what the cause counts and no failure a later request superseded) with
// this code. The history's search also matches titles and node names, so the
// rows are narrowed to the code itself here.
async function activityLoadCauseRequests(code,generation,force=false){
  const cached=ACTIVITY_DATA.causeRequests.get(code);
  if(cached&&(cached.busy||!force&&Date.now()-cached.at<15000))return;
  ACTIVITY_DATA.causeRequests.set(code,{...(cached||{rows:[]}),busy:true,at:cached?cached.at:0});
  const epoch=ACTIVITY_EPOCH;
  try{
    const page=await api(`/analysis/jobs?filter=counted&limit=100&q=${encodeURIComponent(code)}`);
    if(epoch!==ACTIVITY_EPOCH)return;
    if(!activityCurrent(generation)){const c=ACTIVITY_DATA.causeRequests.get(code);if(c)c.busy=false;return;}
    const rows=(page.rows||[]).filter(r=>(r.job_error_code||r.request_error_code)===code);
    ACTIVITY_DATA.causeRequests.set(code,{rows,more:!!page.next_cursor,at:Date.now(),busy:false});
  }catch(e){if(epoch===ACTIVITY_EPOCH)ACTIVITY_DATA.causeRequests.set(code,{rows:cached?cached.rows:[],more:!!(cached&&cached.more),error:e.message,at:Date.now(),busy:false});}
  finally{if(epoch===ACTIVITY_EPOCH)activityRepaint();}
}

// A row that opens loads what only its detail shows.
function activityOnOpen(key){
  const rec=activityRecKeyId(key),cause=activityCauseRequestsCode(key);
  if(rec!=null)activityLoadRecEvents(rec,PAGE_RENDER_GENERATION);
  else if(key.startsWith("job:"))activityLoadJob(key.slice(4),PAGE_RENDER_GENERATION);
  else if(cause)activityLoadCauseRequests(cause,PAGE_RENDER_GENERATION);
}

// ---- actions ------------------------------------------------------------------
// Every control goes through here: it disables itself while the request is in
// flight, reports the server's answer, and refreshes what it changed.
async function activityAct(id,label,request,after="all"){
  if(ACTIVITY_DATA.acting.has(id))return;
  ACTIVITY_DATA.acting.add(id);activityRepaint();
  try{const r=await request();toast((r&&r.note)||label);}
  catch(e){toast(e.message||String(e));}
  finally{
    ACTIVITY_DATA.acting.delete(id);
    ACTIVITY_DATA.overviewAt=0;ACTIVITY_DATA.workAt=0;ACTIVITY_DATA.jobDetail.clear();ACTIVITY_DATA.causeRequests.clear();
    await activityPoll(PAGE_RENDER_GENERATION,after==="all");
    activityRepaint();
  }
}
function activityBusy(id){return ACTIVITY_DATA.acting.has(id)?" disabled":"";}
function activityButton(id,label,onclick,cls="",isNew=false){
  return `<button class="${cls}"${activityBusy(id)} onclick="${esc(onclick)}">${esc(label)}</button>`;
}
function activityStopStream(node,kind,id,title){
  if(!confirm(`Stop ${title||"this stream"}? The viewer's playback ends now.`))return;
  return activityAct(`stop:${kind}:${id}`,"Playback stopped",()=>api("/activity/streams/stop",{method:"POST",body:{node_id:node||null,kind,id:String(id)}}));
}
function activityStopProcess(node,pid,purpose){
  if(!confirm(`Stop ${purpose} (pid ${pid})?\n\nThe process is killed now. Whatever started it sees it exit: a stream reports a failed encoder, a background job records a failed step.`))return;
  return activityAct(`proc:${node}:${pid}`,"Process stopped",()=>api("/activity/processes/stop",{method:"POST",body:{node_id:node||null,pid:Number(pid)}}));
}
function activityStopRecording(id,title){return liveTvStopRecording(id,title);}
function activityStopProducer(node){return activityAct("producer:"+(node||""),"Stopping after this title",()=>api("/activity/producer/stop",{method:"POST",body:{node_id:node||null}}));}
function activitySkipProducer(node){return activityAct("producer-skip:"+(node||""),"Skipped this title",()=>api("/activity/producer/skip",{method:"POST",body:{node_id:node||null}}));}
// One per-node list (scans, offline, processes…) or value (producing) from every
// node that answered, each row tagged with its node. Before the detail carries
// `nodes`, the top-level list is this node's.
/** @returns {any[]} */
function activityNodeWork(d,key){
  const out=[],nodes=d&&d.nodes&&typeof d.nodes==="object"?d.nodes:null;
  const add=(v,id)=>{for(const r of Array.isArray(v)?v:v?[v]:[])out.push({...r,node_id:r.node_id||id});};
  if(nodes&&Object.keys(nodes).length)for(const [id,per] of Object.entries(nodes))add(per&&per[key],id);
  else add(d&&d[key],activityLocalNode());
  return out;
}
function activityStopOffline(node,id){return activityAct(`offline:${id}`,"Offline download stopped",()=>api("/activity/offline/stop",{method:"POST",body:{node_id:node||null,id:String(id)}}));}
function activityReleaseRetained(node,nonce){return activityAct(`kept:${nonce}`,"Released",()=>api("/activity/retained/release",{method:"POST",body:{node_id:node||null,nonce}}));}
function activityJobCancel(id){return activityAct(`job:${id}`,"Cancellation requested",()=>api(`/cluster/jobs/${encodeURIComponent(id)}/cancel`,{method:"POST"}));}
// A retry carries one request id until the server answers, so a response lost
// in transport and a second click make one retry, not two.
const ACTIVITY_RETRY_IDS=new Map();
function activityRetryId(key){
  if(!ACTIVITY_RETRY_IDS.has(key)){
    if(ACTIVITY_RETRY_IDS.size>=128)ACTIVITY_RETRY_IDS.delete(ACTIVITY_RETRY_IDS.keys().next().value);
    ACTIVITY_RETRY_IDS.set(key,crypto.randomUUID());
  }
  return ACTIVITY_RETRY_IDS.get(key);
}
function activityJobRetry(id,node=null){
  const key=`${id}@${node||""}`;
  return activityAct(`job:${id}`,"Retry requested",async()=>{
    const result=await api(`/cluster/jobs/${encodeURIComponent(id)}/retry`,{method:"POST",body:{request_id:activityRetryId(key),...(node?{node_id:node}:{})}});
    ACTIVITY_RETRY_IDS.delete(key);
    return result;
  });
}
function activityJobFront(id){return activityAct(`job:${id}`,"Moved to the front",()=>api(`/cluster/jobs/${encodeURIComponent(id)}/front`,{method:"POST",body:{}}));}
function activityJobRunOn(id,node){return activityAct(`job:${id}`,`Will run on ${activityNodeName(node)}`,()=>api(`/cluster/jobs/${encodeURIComponent(id)}/run-on`,{method:"POST",body:{node_id:node}}));}
// Run, Drain or Pause one group (group null: all background work). Moving
// between Drain and Pause sets the new state before clearing the old, so the
// group never accepts new work in between.
const ACTIVITY_STATE_SAID={running:"Running: new work starts again",paused:"Paused: running work finishes, nothing new starts",draining:"Draining: queued work continues, new requests are declined"};
function activitySetGroupState(group,target){
  const o=ACTIVITY_DATA.overview,now=group?activityGroupState(o&&o.groups.find(g=>g.id===group)):activityAllState(o);
  if(!ACTIVITY_STATE_SAID[target]||now===target)return;
  const body={group:group||null};
  return activityAct(`state:${group||"all"}`,ACTIVITY_STATE_SAID[target],async()=>{
    let r=null;
    if(target==="draining")r=await api("/cluster/jobs/drain",{method:"POST",body:{...body,draining:true}});
    if(target==="paused")r=await api("/cluster/jobs/pause",{method:"POST",body:{...body,paused:true}});
    if(now==="paused")r=await api("/cluster/jobs/pause",{method:"POST",body:{...body,paused:false}})||r;
    if(now==="draining")r=await api("/cluster/jobs/drain",{method:"POST",body:{...body,draining:false}})||r;
    return r;
  });
}
// "Retry all" acts on every failure of the cause that has no retry yet. One
// request acts on a bounded number; while the server says `more`, ask again
// from its cursor, so failures it skipped never hold back the ones behind.
function activityRetryCause(group,code,node=null){
  const epoch=ACTIVITY_EPOCH;
  return activityAct(`cause:${group}:${code}`,"Retry requested",async()=>{
    let retried=0,released=0,superseded=0,existing=0,skipped=0,last=null,calls=0,cursor=null;
    for(;calls<40&&epoch===ACTIVITY_EPOCH;calls++){
      last=await api("/cluster/jobs/retry-cause",{method:"POST",body:{group,code,...(node?{node_id:node}:{}),...(cursor?{cursor}:{})}});
      retried+=Number(last&&last.retried)||0;released+=Number(last&&last.released)||0;superseded+=Number(last&&last.superseded)||0;existing+=Number(last&&last.existing)||0;skipped+=Number(last&&last.skipped)||0;
      cursor=last&&last.cursor||null;
      if(!last||!last.more||!cursor){calls++;break;}
    }
    // One answer carries the server's own note; several are summed.
    if(!last||calls<=1)return last;
    // A released copy index request is not running again: nothing is queued
    // for it until its title is next played as a copy.
    // Nor is a request for an indexing engine no node runs any more: it is
    // settled as superseded.
    const did=[retried||!(released||superseded)?`Retried ${actPlural(retried,"failed job")}`:"",released?`${retried?"released":"Released"} ${actPlural(released,"failed copy index request")}, rebuilt when the title is next played as a copy`:"",superseded?`${retried||released?"settled":"Settled"} ${actPlural(superseded,"request")} for a retired indexing engine as superseded`:""].filter(Boolean).join("; ");
    return {note:`${did}${existing?`; ${existing} already had a retry`:""}${skipped?`; ${skipped} skipped`:""}${last.more?"; more remain":""}.`};
  });
}
function activityNodeIntake(node,accepting){
  if(!accepting&&!confirm(`Stop ${activityNodeName(node)} taking new work? What it is running finishes; new streams and jobs go to other nodes.`))return;
  return activityAct(`intake:${node}`,accepting?"Taking new work again":"No longer taking new work",()=>api(`/cluster/nodes/${encodeURIComponent(node)}/intake`,{method:"POST",body:{accepting}}));
}
// "Run on…" and "Retry on another node": a node chooser built from the nodes
// that answered, never including the one that just refused or failed.
function activityChooseNode(exclude,act){
  const names=activityNames(),ids=Object.keys(names).filter(id=>id!==exclude);
  if(!ids.length){toast("No other node is available");return;}
  const list=ids.map((id,i)=>`${i+1}. ${nodeLabel(names,id)}`).join("\n");
  const pick=prompt(`Run on which node?\n\n${list}\n\nType its number or name.`,"1");
  if(pick==null)return;
  const n=Number(pick),id=Number.isInteger(n)&&n>=1&&n<=ids.length?ids[n-1]:ids.find(id=>nodeLabel(names,id).toLowerCase()===String(pick).trim().toLowerCase());
  if(!id){toast("No node by that name");return;}
  return act(id);
}

// ---- painting -------------------------------------------------------------------
function activityRepaint(){
  if(location.hash!=="#/activity")return;
  const root=document.getElementById("activity-root");if(!root)return;
  activityPatch(root,activityPageHtml());
}
function activitySetTab(tab){
  ACTIVITY_UI.tab=ACTIVITY_TAB_IDS.includes(tab)?tab:"now";
  activityRepaint();activityPoll(PAGE_RENDER_GENERATION,true);
}
function activityTogglePause(){ACTIVITY_UI.paused=!ACTIVITY_UI.paused;activityRepaint();if(!ACTIVITY_UI.paused)activityPoll(PAGE_RENDER_GENERATION,false);}
function activitySetScope(value){ACTIVITY_UI.scope=value;ACTIVITY_UI.work.node=value;ACTIVITY_DATA.workAt=0;activityRepaint();activityPoll(PAGE_RENDER_GENERATION,false);}
function activityInScope(node){return !ACTIVITY_UI.scope||!node||node===ACTIVITY_UI.scope;}
function activityPageHtml(){
  const d=ACTIVITY_DATA.detail;
  if(!d)return ACTIVITY_DATA.detailError?`<div class="empty">${esc(ACTIVITY_DATA.detailError)}</div>`:'<div class="empty" aria-busy="true">Checking current activity…</div>';
  const clustered=activityClustered(d),admin=activityAdmin(),names=activityNames();
  const updated=ACTIVITY_DATA.detailError?`<span class="act-dot bad"></span>Refresh failed: ${esc(ACTIVITY_DATA.detailError)} · showing ${esc(actAgo(ACTIVITY_DATA.detailAt))}`
    :ACTIVITY_UI.paused?`<span class="act-dot"></span>Paused · updated ${esc(actAgo(ACTIVITY_DATA.detailAt))}`:`<span class="act-dot good"></span>Live · updated ${esc(actAgo(ACTIVITY_DATA.detailAt))}`;
  const scope=clustered&&admin?`<label class="act-live">Show <select aria-label="Scope" onchange="activitySetScope(this.value)"><option value=""${ACTIVITY_UI.scope?"":" selected"}>All nodes</option>${Object.keys(names).sort((a,b)=>nodeLabel(names,a).localeCompare(nodeLabel(names,b))).map(id=>`<option value="${esc(id)}"${ACTIVITY_UI.scope===id?" selected":""}>${esc(nodeLabel(names,id))}</option>`).join("")}</select></label>`:"";
  const o=ACTIVITY_DATA.overview;
  const tabs=admin?`<div class="act-tabs" role="tablist" aria-label="Activity views">${[["now","Now",""],["work","Work",o?activityWorkTabCount(o):""],["starts","Starts",""],["nodes",clustered?"Nodes":"Server",clustered?activityNodesAnswered(d):""],["disks","Disks",""]].map(([id,label,count])=>`<button role="tab" data-key="tab:${id}" aria-selected="${ACTIVITY_UI.tab===id}" onclick="activitySetTab('${id}')">${esc(label)}${count?`<span class="cnt">${esc(count)}</span>`:""}</button>`).join("")}</div>`:"";
  const tab=admin?ACTIVITY_UI.tab:"now";
  const body=tab==="work"?activityWorkHtml():tab==="starts"?activityStartsTabHtml():tab==="nodes"?activityNodesHtml():tab==="disks"?activityDisksHtml():activityNowHtml();
  return `<div class="act-phead" data-key="head"><div><h1>Activity</h1><p>${clustered?"Everything Cinema is doing across the cluster, and the controls for it.":"Everything this server is doing, and the controls for it."}</p></div><span class="sp"></span>${scope}<span class="act-live">${updated} <button class="quiet" onclick="activityTogglePause()">${ACTIVITY_UI.paused?"Resume updates":"Pause updates"}</button></span></div>
    ${activityStripHtml(d)}${tabs}<div data-key="body:${tab}">${body}</div>`;
}
function activityNodesAnswered(d){
  const nodes=activityNodeIds(d),missing=activityNodeFailures(d).length;
  return nodes.length?`${nodes.length-missing} of ${nodes.length}`:"";
}
function activityNodeIds(d=ACTIVITY_DATA.detail||{}){
  return [...new Set([...Object.keys(d.node_hostnames||{}),...(d.activity_nodes||[]).map(n=>n.node_id).filter(Boolean)])];
}
