"use strict";
// ---- analysis helpers ------------------------------------------------------
// What the analysis queue's error codes mean, the compact health card Settings
// shows, and the shared stream-route, node and DVR helpers other pages use.
// The queue itself is the Analysis group in Activity › Work.
function analysisErrorInfo(code){
  const known={
    foreground_preempted:["Analysis deferred","The last attempt yielded because media capacity was unavailable or analysis was paused.","This is a saved interruption reason, not a live playback status. Eligible work retries automatically; use Reconcile analysis to inspect older requests.","warn"],
    request_reconciled:["Request superseded","Reconciliation secured a current request before retiring this older one.","The original attempt history and published indexes are preserved.","warn"],
    source_unavailable:["Source file is unavailable","The node could not open the media file at its catalogued location.","Check that the library mount is online and the file is readable, then retry.","bad"],
    source_catalog_read_failed:["Catalog read failed","The server could not load the file or probe facts needed to plan analysis.","Check storage health and server logs, then retry.","bad"],
    source_attestation_failed:["Source verification failed","The file could not be read consistently enough to prove its content identity.","Check the mount and whether another process is replacing the file, then retry.","bad"],
    source_attestation_timeout:["Source verification timed out","Verification reads a fixed 64 MiB sample of the source, so ten minutes without finishing means the mount stopped answering rather than that the file is large.","Check that the library mount is online and responding, then retry. This spends an attempt, so a mount that stays unreachable will exhaust the retry budget.","bad"],
    source_record_failed:["Source identity could not be saved","The source was verified, but its identity could not be committed to the store.","Check database or cluster health, then retry.","bad"],
    source_superseded:["Source changed after this request","The catalog now points at a newer version of the file.","Queue a fresh analysis for the current file.","warn"],
    source_changed:["Source changed during analysis","The file changed while the index was being built, so the result was discarded.","Wait for the file copy or replacement to finish, then retry.","warn"],
    source_deleted:["Source was removed","The catalog file was deleted while analysis was pending.","No action is needed unless the deletion was unexpected.","warn"],
    pipeline_superseded:["Analysis pipeline changed","The server’s index pipeline changed while this job was running.","Retry to build with the current pipeline.","warn"],
    invalid_cache_identity:["Invalid cache identity","The server could not derive a safe content-addressed key for this source.","Inspect server logs; retry after correcting the source metadata.","bad"],
    queue_write_failed:["Queue update failed","The analysis request could not be handed to the shared index queue.","Check database or cluster health; the request will retry automatically.","bad"],
    queue_full_or_busy:["Analysis queue is busy","The shared index queue could not accept another handoff yet.","No action is needed; this request retries automatically.","warn"],
    job_terminal:["The index job for this file already failed","A worker job for exactly this source and pipeline is already terminal, so this request cannot hand off to it. Repeating would retry forever without ever getting further.","Read the attempt history on that job for what it hit, fix that, then reopen the failed work in bulk from the Attention filter.","bad"],
    lease_expired:["The claim lapsed","The node that claimed this work stopped renewing its lease before it finished.","Another node reclaims it automatically; repeated lapses mean the owner is overloaded, restarting, or losing the store.","warn"],
    queue_expired:["Waited too long for a slot","The job sat queued past its eligibility window without any node claiming it.","Check that the target node is up and analysis is not paused in Activity › Work, then retry.","warn"],
    node_local_refusal:["Returned by the node that held it","This node could not reach the source, so it handed the claim back without spending a retry.","No action: another node with the mount will take it. Persisting means no node can read the file.","warn"],
    attempt_limit:["Retry limit reached","Repeated source or store failures exhausted the automatic retry budget.","Every attempt is listed below; resolve what those codes name, then retry manually.","bad"],
    index_budget_exceeded:["Index build timed out","The selected-video index pass exceeded its per-file budget.","The bounded retry cycle will try again at the time shown below.","warn"],
    index_probe_timeout:["Video timing probe timed out","The bounded metadata probe could not establish the selected video duration in time.","The bounded retry cycle will try again at the time shown below.","warn"],
    index_source_io:["Source read failed","The held source could not be read while building the video index.","Transient I/O failures retry automatically; terminal failures need storage inspection.","bad"],
    index_process_failed:["Index process failed","The index process did not exit successfully; its bounded exit detail is shown in Technical details.","Transient resource failures retry automatically; other exits need server-log inspection.","bad"],
    index_video_shortfall:["Selected video ended early","The process exited successfully, but indexed video coverage did not reach the selected video duration.","Inspect the expected and covered durations before starting a new generation.","bad"],
    index_completion_unverified:["Video completion could not be verified","Selected-stream metadata or timeline semantics could not prove that the output covered the complete video.","Review the timing provenance; this is unavailable evidence, not proof of damaged media.","bad"],
    index_output_malformed:["Index output was malformed","The process exited successfully, but its fragment stream was incomplete or invalid.","Inspect the bounded process diagnostics before retrying.","bad"],
    index_retry_window_expired:["Index retry window ended","The fixed seven-day retry cycle ended before another safe attempt could complete.","Start an explicit administrator generation after resolving the underlying attempt history.","bad"],
    unsupported:["VOD analysis is not supported","The file’s codec or fragment structure cannot produce a safe VOD HLS index.","Live HLS can be used when live recovery is enabled in Playback settings; rebuilding will not help unless the source changes.","bad"],
    truncated:["Legacy index output was incomplete","The original record did not preserve enough detail to identify why analysis stopped early.","Preview the video-completion repair to resolve the exact pipeline without replacing successful siblings.","bad"],
    encode_failed:["Index encoding failed","The index was built but could not be serialized into the cache artifact.","Inspect server logs and retry; repeated failures need a server fix.","bad"],
    pipeline_version_unavailable:["Indexing engine retired","The request named an index engine digest that no running node provides any more.","The queue reconciles these onto the live engine automatically; if they persist, check that the target node is up and indexing.","warn"],
    local_publish_failed:["Index could not be published","The completed artifact could not be written to this node’s index cache.","Check free space and permissions on the cache directory, then retry.","bad"],
  };
  const parts=known[code]||[String(code||"Analysis failed").replace(/_/g," "),"The analysis pipeline reported an unrecognized error code.","Copy the diagnostics and inspect the server logs before retrying.","bad"];
  return {title:parts[0],detail:parts[1],next:parts[2],tone:parts[3]};
}
function analysisCounts(value){
  const summary=value&&value.summary?value.summary:(value||{});
  return {...summary,active:summary.active??summary.working??0,attention:summary.attention??summary.failed??0,expected:summary.expected??0};
}
// The queue's own verdict, in one sentence, before any of the counts.
//
// The counts have always been here. What was missing is the thing that turns
// "12,193 claims, 9,915 lost leases, nothing built in three days" into a
// sentence somebody reads: a queue that fails every job it claims looks, in a
// list of jobs, exactly like a queue with a lot of history.
// Every figure here is fleet-wide: the jobs table is replicated and carries
// no record of which node watched a transition, so every node renders the same
// sentence. Saying "this node" would send an operator to restart the one
// machine they happen to be looking at.
function analysisVerdictLine(value){
  const health=value&&value.health;
  if(!health||!health.verdict) return "";
  const ready=health.ready_24h||0, claimed=health.claimed_24h||0, waiting=health.claimable||0;
  const age=health.last_ready_at_ms?fmtAgo(Math.floor(health.last_ready_at_ms/1000)):"never";
  const plural=(n,word)=>`${n} ${word}${n===1?'':'s'}`;
  // A queue that never got as far as a claim and a queue that claims and
  // fails are the same outage wearing different faces. Name whichever one the
  // numbers actually show, because they point at different first moves.
  const stranded=health.incompatible||0;
  const deadDetail=claimed===0&&stranded>=waiting&&stranded>0
    ? `${plural(stranded,'request')} queued under an index engine no node runs, and nothing picked up in 24 hours. Last index built ${age}.`
    : claimed===0&&waiting>0
    ? `${plural(waiting,'job')} waiting and nothing picked up in 24 hours. Last index built ${age}.`
    : `${plural(claimed,'job')} picked up in 24 hours and nothing finished. Last index built ${age}.`;
  const said={
    dead:["bad","The index queue is not producing",deadDetail],
    degraded:["warn","The index queue is struggling",
      `${ready} built in the last 24 hours against ${plural(claimed,'job')} picked up, with ${plural(health.lease_losses_since_start||0,'lost lease')} and ${health.attempt_limit_24h||0} out of retries. Last index built ${age}.`],
    healthy:["ready","The index queue is producing",
      `${ready} built in the last 24 hours. Last index built ${age}.`],
    idle:["cancelled","No index completions reported in the last 24 hours",
      "This health sample reports no claims or completions. Queued and running counts below describe retained work and can differ from this sample."],
  }[health.verdict];
  if(!said) return "";
  const [tone,title,detail]=said;
  return `<div class="analysis-verdict ${tone}"><b>${esc(title)}</b><p>${esc(detail)}</p></div>`;
}
// What is in front of the queue, split the way the verdict splits it: work a
// live engine can claim, work still inside its retry wait, and work under an
// engine digest no node runs (which nothing will ever claim until it is
// reconciled). Then the failures by code, largest first.
function analysisQueueBreakdown(health){
  if(!health||health.eligible===undefined) return "";
  const oldest=health.oldest_queued_at_ms?fmtAgo(Math.floor(health.oldest_queued_at_ms/1000)):"none";
  const codes=(health.failed_by_code||[]).slice().sort((a,b)=>b.count-a.count);
  const failed=codes.length
    ? `<table class="analysis-failed-codes"><thead><tr><th>Failed by code</th><th>Rows</th><th></th></tr></thead><tbody>${codes.map(row=>{
        const info=analysisErrorInfo(row.code);
        const reopen=row.code==="other"?"":`<button class="ghost sm" onclick='reopenFailedByCode(${esc(JSON.stringify(row.code))},this)'>Reopen…</button>`;
        return `<tr><td title="${esc(row.code)}">${esc(info&&info.title?info.title:row.code)}</td><td>${esc(String(row.count))}</td><td>${reopen}</td></tr>`;
      }).join("")}</tbody></table>`
    : "";
  return `<p class="analysis-queue-split">Eligible ${esc(String(health.eligible||0))} · waiting ${esc(String(health.waiting||0))} · incompatible engine ${esc(String(health.incompatible||0))} · oldest queued ${esc(oldest)}</p>${failed}`;
}
function analysisSummaryCard(value,context="activity"){
  const s=analysisCounts(value), attention=s.attention||0, active=s.active||0, expected=s.expected||0;
  const headline=s.available===false?"Analysis status is unavailable"
    :s.paused?"Analysis is paused"
    :attention?`${attention} recent result${attention===1?' needs':'s need'} attention`
    :active?`${active} unfinished analysis job${active===1?'':'s'}`
    :s.ready?"Recent analysis results look healthy":"No recent analysis results";
  const detail=s.available===false?"Activity is still available. Refresh to retry analysis health separately."
    :s.paused?"Existing indexes still serve and a viewer waiting on a title still gets its index; background analysis waits until you press Run in Activity › Work."
    :attention?"Activity › Work › Analysis groups every failure by cause, with a retry per cause."
    :active?"Source verification and index builds yield to foreground playback automatically."
    :s.ready?`${s.ready} recent file${s.ready===1?' is':'s are'} ready for VOD HLS. Activity › Work › Analysis keeps the full searchable history.`
    :"This compact summary covers active work and recent terminal results; Activity › Work › Analysis has the exact retained history.";
  const latest=s.latest_error&&s.latest_error.code?analysisErrorInfo(s.latest_error.code):null;
  const briefSummary=value&&value.summary?value.summary:value;
  return `<div class="analysis-brief">${analysisVerdictLine(briefSummary)}${analysisQueueBreakdown(briefSummary&&briefSummary.health)}<div class="analysis-brief-head"><div><h2>${esc(headline)}</h2><p>${esc(detail)}</p></div>
      <div class="analysis-actions"><a class="ghost sm" href="#/activity/analysis">Open in Activity</a>${context==="activity"?`<button class="ghost sm" onclick="openAnalysisSettings()">Settings</button>`:""}</div></div>
    <div class="analysis-brief-status">
      <span class="analysis-state running">${s.available===false?"—":s.running??"—"} running</span>
      <span class="analysis-state queued">${s.available===false?"—":s.queued??"—"} queued</span>
      <span class="analysis-state submitted">${s.available===false?"—":s.submitted??"—"} submitted</span>
      <span class="analysis-state failed">${attention} recent attention</span>
      <span class="analysis-state cancelled">${expected} recent expected</span>
      <span class="analysis-state ready">${s.ready||0} recent ready</span>
      <span class="analysis-state ${s.paused?'cancelled':'ready'}">Queue ${s.paused?'paused':'running'}</span>
    </div>${latest&&attention?`<div class="analysis-sub">Latest problem: <b>${esc(latest.title)}</b></div>`:""}${analysisSourceHolders(value)}</div>`;
}
function analysisSourceResourceLabel(resourceKey,roots){
  const key=String(resourceKey||""),prefix="source_io:root/";
  if(!key.startsWith(prefix))return key;
  const root=(roots||[]).find(row=>String(row.root_id)===key.slice(prefix.length));
  return root?.root_path?`${root.library_name||"Library"} · ${root.root_path}`:"Source root";
}
function analysisSourceHolders(value){
  const holders=value&&value.source_io_holders;
  if(!Array.isArray(holders)) return "";
  if(!holders.length) return `<div class="analysis-sub">No source readers currently hold a lease.</div>`;
  // Node rows are informational. Root rows show the enforced shared limit.
  const capacity=value.source_capacity||{},nodes=capacity.nodes||[],roots=capacity.roots||[];
  const names=value.node_hostnames||{};
  const byNode=new Map();
  for(const holder of holders){const node=holder.origin_node_id||"";if(!byNode.has(node))byNode.set(node,[]);byNode.get(node).push(holder);}
  const now=Number(value.now_ms)||Date.now();
  const groups=[...byNode.keys()].sort().map(node=>{
    const c=nodes.find(row=>String(row.node_id)===node);
    const head=c?`${esc(names[node]||node)} — ${esc(c.maintenance)} maintenance${c.live?` · ${esc(c.live)} live`:""}${c.playback?` · ${esc(c.playback)} playback`:""}`:esc(names[node]||node||"Unknown node");
    const rows=byNode.get(node).map(holder=>{
      const why=holder.priority==="foreground"?`playback${holder.phase?` (${holder.phase.replace(/_/g," ")})`:""}`:holder.priority==="viewer"?"live demand":"maintenance";
      const phase=holder.phase&&holder.priority!=="foreground"?` · ${holder.phase.replace(/_/g," ")}`:"";
      const progress=holder.last_phase_at_ms?` · phase changed ${fmtAgo(Math.floor(holder.last_phase_at_ms/1000))}`:" · useful progress unavailable";
      const age=Number.isFinite(Number(holder.lease_expires_at_ms))?(holder.lease_expires_at_ms>now?` · lease ${Math.ceil((holder.lease_expires_at_ms-now)/1000)}s left`:` · lease expired ${Math.floor((now-holder.lease_expires_at_ms)/1000)}s ago`):"";
      const counted=holder.counts_against==="none"?" · not counted":holder.counts_against==="root"?" · counts against its library root":holder.counts_against==="domain"?" · also counts against its storage domain":"";
      const work=holder.origin_job_kind?`<a href="#/activity/jobs/${esc(encodeURIComponent(holder.work_id))}" title="Open the job to cancel it">${esc(holder.kind.replace(/_/g," "))}</a>`:esc(holder.kind.replace(/_/g," "));
      return `<li><b>${esc(why)}</b> ${work} · ${esc(analysisSourceResourceLabel(holder.resource_key,roots))} · ${esc(holder.work_id)} · started ${fmtAgo(Math.floor(holder.started_at_ms/1000))}${esc(phase)}${esc(age)}${esc(counted)}${esc(progress)}</li>`;
    }).join("");
    return `<li data-source-node="${esc(node)}"><b>${head}</b><ul>${rows}</ul></li>`;
  }).join("");
  const rootCaps=roots.map(root=>{
    const label=root.root_path?(root.library_name||"Library")+" · "+root.root_path:(root.library_name==="Removed library root"?"Source root":root.library_name||"Source root");
    return `<li data-source-root="${esc(root.root_id)}"><b>${esc(label)}</b> — ${esc(root.maintenance)} of ${esc(root.readers)} maintenance readers${root.live?` · ${esc(root.live)} live`:""}${root.waiting_to_apply?" · above its limit, applies as readers finish":""}</li>`;
  }).join("");
  return `<details class="analysis-sub"><summary>${holders.length} source lease${holders.length===1?"":"s"} across ${byNode.size} node${byNode.size===1?"":"s"}</summary>${rootCaps?`<p>Per-root reader limits</p><ul>${rootCaps}</ul>`:""}<ul>${groups}</ul></details>`;
}
function openAnalysisSettings(){
  try{ localStorage.setItem("plurx_settings_tab","analysis"); }catch(error){}
  if(settingsTab()==="analysis"&&isSettingsRoute(location.hash)) viewSettings(++PAGE_RENDER_GENERATION,false);
  else location.hash="#/settings/analysis";
}
// Reopen one failure cause in bulk: dry run first for the count, then the
// same call for real. Codes the operator cannot act on (`other`) get no button.
async function reopenFailedByCode(code,btn){
  const label=btn&&btn.textContent;
  if(btn){btn.disabled=true;btn.textContent="Checking…";}
  try{
    const body={limit:500,last_error_code:code};
    const preview=await api("/analysis/reopen",{method:"POST",body:{...body,dry_run:true}});
    const rows=preview.reopened||0, files=preview.files||0;
    if(!rows){ toast("Nothing with that error is reopenable"); return; }
    const more=preview.scan_truncated||preview.stopped_at_headroom?" There is more waiting than one run can take; run it again afterwards.":"";
    if(!confirm(`Reopen ${rows} failed analysis ${rows===1?'item':'items'} across ${files} ${files===1?'file':'files'}?${more}`)) return;
    if(btn) btn.textContent="Reopening…";
    const done=await api("/analysis/reopen",{method:"POST",body:{...body,dry_run:false}});
    toast(`${done.reopened||0} reopened${done.skipped_unavailable?`, ${done.skipped_unavailable} changed or already had a successor`:""}`);
  }catch(error){ toast(error.message||"Couldn’t reopen analysis"); }
  finally{ if(btn&&document.body.contains(btn)){btn.disabled=false;btn.textContent=label;} }
}
// The cluster path one stream took (CLUSTER-FEATURE-VISIBILITY.md, "Activity
// roles"): the node the viewer talks to, how the work got placed, and the node
// doing it. A peer older than those fields sends none of them, and its row
// keeps the single "Serving node" it always had rather than a guessed path.
const ACTIVITY_VIA_LABELS={local:"local",remote_placement:"remote placement",source_forward:"sharing forward",receiver_forward:"sharing forward",takeover:"taken over"};
const ACTIVITY_PLACEMENT_OUTCOMES={placed:"placed",admission_refused:"refused",worker_failed:"worker failed",clock_skipped:"skipped, clock out of step",grant_refused:"grant refused"};
function activityRoute(de){
  if(!de||typeof de.via!=="string"||!de.worker_node_id)return null;
  // A takeover successor does not know which node relays it; the path then
  // starts at the worker and the detail names no viewer's node.
  return {ingress:de.ingress_node_id||de.worker_node_id,ingressKnown:!!de.ingress_node_id,worker:de.worker_node_id,via:de.via,
    from:de.predecessor_node_id||null,attempts:Array.isArray(de.placement_attempts)?de.placement_attempts:[]};
}
function activityViaLabel(route,names){
  const label=Object.prototype.hasOwnProperty.call(ACTIVITY_VIA_LABELS,route.via)?ACTIVITY_VIA_LABELS[route.via]:"cluster path";
  return route.via==="takeover"&&route.from?`${label} from ${nodeLabel(names,route.from)}`:label;
}
function activityPlacementOutcome(outcome){
  return Object.prototype.hasOwnProperty.call(ACTIVITY_PLACEMENT_OUTCOMES,outcome)
    ?ACTIVITY_PLACEMENT_OUTCOMES[outcome]:String(outcome||"").replace(/_/g," ");
}
// Why the coordinator settled on this worker: every node it asked before it,
// with that node's own answer. Shown only when the attempts are known.
function activityWhyWorker(route,names){
  const refused=route.attempts.filter(attempt=>attempt.node_id!==route.worker||attempt.outcome!=="placed");
  if(!refused.length)return "";
  return refused.map(attempt=>`${nodeLabel(names,attempt.node_id)}: ${activityPlacementOutcome(attempt.outcome)}${attempt.detail?`, ${attempt.detail}`:""}.`).join(" ");
}
let SEARCH_DATA=null;
function paintSearchResults(){
  if(!SEARCH_DATA||location.hash!==SEARCH_DATA.route)return;
  const {query,results}=SEARCH_DATA;
  const scope=document.getElementById('search-kind')?.value||'all';
  const list=scope==='all'?results:results.filter(it=>it.kind===scope);
  const equal=it=>String(it.title||'').trim().toLocaleLowerCase()===query.trim().toLocaleLowerCase();
  const exact=list.filter(equal),other=list.filter(it=>!equal(it));
  const groups=[['Exact title matches',exact],...['show','movie','episode','book','audiobook','video','photo','folder'].map(kind=>[({show:'Series',movie:'Movies',episode:'Episodes',book:'Books',audiobook:'Audiobooks',video:'Videos',photo:'Photos',folder:'Folders'})[kind],other.filter(it=>it.kind===kind)])];
  const known=new Set(groups.flatMap(([,items])=>items));const remaining=other.filter(it=>!known.has(it));if(remaining.length)groups.push(['Other results',remaining]);
  document.getElementById('search-results').innerHTML=groups.filter(([,items])=>items.length).map(([name,items])=>`<section class="search-group"><h2>${name} <span class="muted">· ${items.length}</span></h2>${grid(items)}</section>`).join('')||'<div class="empty">No matching titles. Try another search term or choose All types.</div>';
  document.getElementById('search-result-count').textContent=`${list.length} result${list.length===1?'':'s'}`;
  paintSemanticResults();
}
function libraryBrowseTools(libs){
  return `<div class="search-tools"><label>Library <select id="library-scope" onchange="setLibraryScope(this.value)"><option value="">All libraries in this view</option>${libs.map(l=>`<option value="${l.id}">${esc(l.name)}</option>`).join('')}</select></label><label>Find <input id="library-find" type="search" placeholder="Title…" oninput="setLibraryFind(this.value)"></label><label>Posters <select onchange="setIconSize(this.value)">${POSTER_SIZES.map(size=>`<option value="${size[0]}"${posterSize()===size[0]?' selected':''}>${esc(size[1])}</option>`).join('')}</select></label><button class="ghost sm" onclick="clearLibraryBrowse()">Clear filters</button></div>`;
}
let LIB_SCOPE='',LIB_FIND='';
function setLibraryScope(value){LIB_SCOPE=value;LIB_PAGE_AT=0;if(LIB_VIEW)LIB_VIEW.draw(LIB_VIEW.done);}
function setLibraryFind(value){LIB_FIND=value;LIB_PAGE_AT=0;if(LIB_VIEW)LIB_VIEW.draw(LIB_VIEW.done);}
function clearLibraryBrowse(){LIB_SCOPE='';LIB_FIND='';LIB_FILTER='all';LIB_PAGE_AT=0;for(const id of ['library-scope','library-find']){const el=document.getElementById(id);if(el)el.value='';}document.querySelectorAll('[data-library-watch-filter]').forEach(el=>el.value='all');if(LIB_VIEW)LIB_VIEW.draw(LIB_VIEW.done);}

let ACTIVITY_DETAIL_BUSY=0, ACTIVITY_SNAPSHOT=null;
const ACTIVITY_DVR={rows:[],next:null,loaded:false,error:null,loading:false};
const DVR_SHARED={overview:null,error:null,receivedAt:0,busy:null,queued:false,timer:null,
  failures:0,serial:0,scope:null,lastLiveMarkRefresh:0,lastActiveKey:""};
function dvrOverviewValid(value){
  return value&&value.version===1&&["complete","partial","unavailable"].includes(value.availability)
    &&Array.isArray(value.active)&&value.counts&&typeof value.counts==="object";
}
function dvrActiveKey(value){
  return (value&&value.active||[]).map(row=>`${row.recording_id}:${row.display_state}:${row.observation&&row.observation.attempt||0}`).join("|");
}
function dvrSetOverview(value){
  if(!dvrOverviewValid(value)) throw new Error("The DVR overview response is invalid.");
  const prior=DVR_SHARED.lastActiveKey, next=dvrActiveKey(value);
  DVR_SHARED.overview=value;DVR_SHARED.error=null;DVR_SHARED.failures=0;
  DVR_SHARED.receivedAt=performance.now();DVR_SHARED.lastActiveKey=next;
  dvrPaintGlobal();refreshLiveTvDvrUi();
  if(location.hash.startsWith("#/recordings")) paintRecordingsPage();
  // Exact-airing marks come from the schedule document. When an active row
  // appears or disappears, refresh that document at most once in 30 seconds;
  // the five-second overview itself never refetches the guide provider.
  if(location.hash==="#/live-tv"&&prior!==next&&Date.now()-DVR_SHARED.lastLiveMarkRefresh>30000){
    DVR_SHARED.lastLiveMarkRefresh=Date.now();
    loadLiveTvDvr(PAGE_RENDER_GENERATION,location.hash);
  }
}
function dvrOverviewFresh(value,receivedAt,now=performance.now()){
  if(!value||value.availability==="unavailable")return false;
  if(value.availability==="partial"&&value.observation_age_ms==null)return false;
  const clientAge=receivedAt?Math.max(0,now-receivedAt):0;
  return Number(value.observation_age_ms||0)+clientAge<=20000;
}
function dvrIndicatorText(value,fresh=dvrOverviewFresh(value,DVR_SHARED.receivedAt)){
  const counts=value&&value.counts||{};
  const active=["recording","starting","reconnecting","finishing","unconfirmed"]
    .reduce((total,key)=>total+Number(counts[key]||0),0);
  if(!fresh)return active?"Status unavailable":"";
  const parts=[];
  if(counts.recording)parts.push(`${counts.recording} recording`);
  if(counts.starting)parts.push(`${counts.starting} starting`);
  if(counts.reconnecting)parts.push(`${counts.reconnecting} reconnecting`);
  if(counts.finishing)parts.push(`${counts.finishing} finishing`);
  if(counts.unconfirmed)parts.push(`${counts.unconfirmed} unconfirmed`);
  return parts.join(" · ");
}
function dvrPaintGlobal(){
  const mount=document.getElementById("dvr-global");if(!mount)return;
  // The header indicator is part of the Recordings section's nav presence:
  // with the DVR switch off it stays dark (.dvr-global without .on is hidden).
  if(!featureVisible("recordings")){mount.className="dvr-global";mount.innerHTML="";mount.title="DVR status";return;}
  const value=DVR_SHARED.overview, fresh=dvrOverviewFresh(value,DVR_SHARED.receivedAt);
  const unavailable=!fresh;
  const text=dvrIndicatorText(value,fresh);
  mount.className=`dvr-global${text?" on":""}${unavailable?" unavailable":""}`;
  mount.innerHTML=text?`<span class="rec-dot"></span><span>${esc(text)}</span>`:"";
  mount.title=value&&value.observation_age_ms!=null?`DVR observed ${Math.round(value.observation_age_ms/1000)} seconds ago`:"DVR status";
}
function dvrPollDelay(){
  const value=DVR_SHARED.overview,counts=value&&value.counts||{};
  const active=["recording","starting","reconnecting","finishing","unconfirmed"].some(key=>Number(counts[key])>0);
  const backoff=Math.min(30000,5000*Math.pow(2,Math.min(DVR_SHARED.failures,3)));
  if(active)return Math.max(5000,backoff);
  const start=value&&Number(value.next_capture_start);
  const base=Number.isFinite(start)?Math.max(1000,Math.min(30000,start*1000-Date.now())):30000;
  return Math.max(base,backoff);
}
function dvrSchedulePoll(){
  clearTimeout(DVR_SHARED.timer);DVR_SHARED.timer=null;
  if(document.visibilityState==="hidden"||!TOKEN||!ME)return;
  const route=location.hash||"#/";
  if(route==="#/activity")return; // activity/detail already carries this projection
  DVR_SHARED.timer=setTimeout(()=>dvrRefreshOverview(),dvrPollDelay());
}
async function dvrRefreshOverview(force=false){
  if(!TOKEN||!ME||document.visibilityState==="hidden")return;
  if(DVR_SHARED.busy){DVR_SHARED.queued=DVR_SHARED.queued||force;return DVR_SHARED.busy;}
  const serial=++DVR_SHARED.serial,scope=TOKEN;
  const request=api("/dvr/overview",{signal:AbortSignal.timeout(4000)}).then(value=>{
    if(serial!==DVR_SHARED.serial||scope!==TOKEN)return;
    dvrSetOverview(value);
  }).catch(error=>{
    if(serial!==DVR_SHARED.serial||scope!==TOKEN)return;
    DVR_SHARED.failures++;
    DVR_SHARED.error=error&&error.message||"DVR status could not be loaded";dvrPaintGlobal();refreshLiveTvDvrUi();
    if(location.hash.startsWith("#/recordings"))paintRecordingsPage();
  }).finally(()=>{
    if(DVR_SHARED.busy===request)DVR_SHARED.busy=null;
    if(DVR_SHARED.queued){DVR_SHARED.queued=false;dvrRefreshOverview(true);}else dvrSchedulePoll();
  });
  DVR_SHARED.busy=request;return request;
}
function dvrRouteChanged(route){
  clearTimeout(DVR_SHARED.timer);DVR_SHARED.timer=null;
  if(DVR_SHARED.scope!==TOKEN){
    DVR_SHARED.scope=TOKEN;DVR_SHARED.overview=null;DVR_SHARED.error=null;DVR_SHARED.failures=0;DVR_SHARED.lastActiveKey="";
    DVR_SHARED.serial++;
  }
  if(route==="#/activity")return;
  if(route==="#/live-tv"||route.startsWith("#/recordings"))dvrRefreshOverview(true);
  else dvrSchedulePoll();
}
document.addEventListener("visibilitychange",()=>{
  if(document.visibilityState==="hidden"){clearTimeout(DVR_SHARED.timer);DVR_SHARED.timer=null;}
  else{
    dvrRouteChanged(location.hash||"#/");
    if(dvrDetailRoute()&&DVR_PAGE.selectedId){clearTimeout(DVR_PAGE.historyTimer);refreshDvrHistory(DVR_PAGE.selectedId);}
  }
});
// `/dvr/recordings` deliberately has its own page envelope. Schedule is
// `{conflicts,rows}` and rules are an array, so accepting any object with an
// array somewhere inside it would hide a server/client contract mismatch.
function dvrRecordingsPage(value){
  if(!value||typeof value!=="object"||Array.isArray(value)||!Array.isArray(value.rows))
    throw new Error("The recording list response is invalid.");
  if(value.next!=null&&(typeof value.next!=="string"||value.next.length===0))
    throw new Error("The recording list cursor is invalid.");
  return {rows:value.rows,next:value.next||null};
}
function activityNodeFailures(d){
  return (d.activity_nodes||[]).filter(node=>node.status&&node.status!=="answered");
}
function activityNodeStatusText(status){
  return ({unhealthy:"unhealthy",unreachable:"unreachable",timed_out:"timed out",
    refused:"refused the activity request",http_error:"returned an HTTP error",
    unsupported:"does not publish Activity HTTP",
    invalid_response:"sent an invalid response",local_unavailable:"could not be asked from this server",unavailable:"directory unavailable"})[status]||"unavailable";
}
// A node id is stable but names nothing: nobody recognizes a machine from
// `5deeeebc-…`. The response carries the roster's id -> short-hostname map, so
// every node the page mentions is labelled with the name its operator uses at a
// shell. The map is passed in rather than kept in a module variable, so a
// snapshot that arrives without one (a household member's read, a roster read
// that failed) cannot be painted with the names of the snapshot before it.
//
// Callers guarantee a node id; the map is what may be missing.
function nodeLabel(names,nodeId){
  const name=names&&names[nodeId];
  return typeof name==="string"&&name?name:nodeId;
}