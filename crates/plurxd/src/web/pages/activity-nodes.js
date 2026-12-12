"use strict";
// ---- Activity › Nodes (Server on a standalone install) ---------------------
// One full-width table, a row per node: how full each resource is, and counts
// of viewers, recordings, jobs and kept output. A row opens in place to show
// what the node is running, its processes, kept output and readers, with the
// node-level action (stop taking new work) in the footer. A node that did not
// answer is named and shown as unknown, never as idle.
const ACTIVITY_CLUSTER={status:null,at:0,busy:false,error:null};
async function activityLoadClusterStatus(generation){
  const c=ACTIVITY_CLUSTER;if(c.busy||Date.now()-c.at<5000||!activityClustered())return;
  c.busy=true;const epoch=ACTIVITY_EPOCH;
  try{const s=await api("/cluster/status",{keepSessionOn401:true});if(epoch!==ACTIVITY_EPOCH||!activityCurrent(generation))return;c.status=s;c.at=Date.now();c.error=null;}
  catch(e){if(epoch===ACTIVITY_EPOCH){c.error=e.message||String(e);c.at=Date.now();}}
  finally{if(epoch===ACTIVITY_EPOCH){c.busy=false;activityRepaint();}}
}
function activityMini(u,l){
  if(u==null||l==null)return '<span class="muted">unknown</span>';
  return `<div class="act-mini"><div class="rb ${l&&u>=l?"full":""}"><i style="width:${l?Math.min(100,Math.round(u/l*100)):0}%"></i></div><span>${esc(u)}/${esc(l)}</span></div>`;
}
function activityNodeFacts(id){
  const d=ACTIVITY_DATA.detail||{},o=ACTIVITY_DATA.overview,local=activityLocalNode()||id;
  const per=(d.nodes&&d.nodes[id])||(id===local||!activityClustered()?{processes:d.processes||[],retained_output:d.retained_output||[],producing:d.producing||null,offline:d.offline||[],scans:d.scans||[]}:null);
  const w=d.workers&&d.workers[id];
  const status=(d.activity_nodes||[]).find(n=>n.node_id===id);
  const answered=!activityClustered()||!status||status.status==="answered";
  const fresh=w&&Date.now()-w.observed_at_ms<30000&&answered;
  const watchers=activityWatchers(d).filter(x=>(x.live?x.live.owner_node_id:(activityRoute(x.de)?.worker||x.de.node_id))===id||(!activityClustered()));
  const recs=(ACTIVITY_DVR.rows||[]).filter(r=>!activityClustered()||(r.observation&&r.observation.owner_node_id)===id);
  const jobs=(o&&o.running||[]).filter(j=>!activityClustered()||j.owner_node_id===id);
  const kept=per?(per.retained_output||[]).reduce((n,r)=>n+(Number(r.bytes)||0),0):null;
  // The overview lists at most 50 running jobs; its per-node counts are whole.
  const counted=o&&o.nodes&&(activityClustered()?o.nodes[id]:Object.values(o.nodes)[0]);
  const jobCount=counted&&Number.isFinite(counted.running)?counted.running:jobs.length;
  return {id,per,w,fresh,answered,status,watchers,recs,jobs,jobCount,kept};
}
function activityNodeIdsAll(){
  const d=ACTIVITY_DATA.detail||{};
  if(!activityClustered())return [activityLocalNode()||"local"];
  return [...new Set([...activityNodeIds(d),...Object.keys(d.workers||{})])].sort((a,b)=>activityNodeName(a).localeCompare(activityNodeName(b)));
}
function activityNodeRowHtml(f,leader){
  const key="node:"+f.id,open=activityIsOpen(key),clustered=activityClustered(),local=f.id===activityLocalNode();
  const name=clustered?activityNodeName(f.id):"This server";
  const roles=clustered?[f.id===leader?"Leader":"",(ACTIVITY_CLUSTER.status&&(ACTIVITY_CLUSTER.status.membership.nodes||[]).find(n=>n.node_id===f.id)||{}).is_voter?"Voter":(ACTIVITY_CLUSTER.status?"Learner":""),local?"This node":""].filter(Boolean):[];
  const unread=(f.per&&f.per.scans||[]).find(sc=>sc.status&&sc.status.phase==="queued"&&sc.status.error);
  const note=!f.answered?`Did not answer: ${activityNodeStatusText(f.status.status)} · its work may be missing`:f.w&&!f.w.accepting_work?"Not taking new work":unread?unread.status.error:"";
  const tone=!f.answered?"bad":note?"warn":"good";
  const w=f.fresh?f.w:null,num=v=>f.answered?esc(String(v)):"—";
  return `<tr class="nrow" data-key="${esc(key)}" data-open-key="${esc(key)}" onclick='activityRowClick(event,${esc(JSON.stringify(key))})'><td>${activityChevron(key,`Show details for ${name}`)} <span class="act-dot ${tone}"></span> <b style="font-size:14px">${esc(name)}</b> ${roles.map(t=>`<span class="act-tag">${esc(t)}</span>`).join(" ")}${note?` <span class="${tone}" style="font-size:12.5px;margin-left:8px">${esc(note)}</span>`:""}</td>
    <td>${w?activityMini(w.heavy_in_use,w.heavy_limit):activityMini()}</td><td>${w?activityMini(w.software_used,w.software_limit):activityMini()}</td><td>${w?activityMini(w.hardware_used,w.hardware_limit):activityMini()}</td><td>${activityReadersMini(f.id)}</td>
    <td class="mono">${num(f.watchers.length)}</td><td class="mono">${num(f.recs.length)}</td><td class="mono">${num(f.jobCount)}</td><td class="mono">${f.kept==null?"—":esc(fmtBytes(f.kept)||"0 B")}</td></tr>
    <tr class="drawer" data-key="det:${esc(key)}"${open?"":" hidden"}><td colspan="9">${open?activityNodeDetailHtml(f,local):""}</td></tr>`;
}
// Source readers: background reads a node holds now (every node's, for id
// null), against the per-folder limit the cluster enforces across all nodes.
function activityNodeReaders(id){
  const a=ACTIVITY_DATA.detail&&ACTIVITY_DATA.detail.analysis||{},holders=Array.isArray(a.source_io_holders)?a.source_io_holders:[],roots=a.source_capacity&&a.source_capacity.roots||[];
  const mine=holders.filter(h=>id==null||!activityClustered()||h.origin_node_id===id);
  return {mine,roots,used:mine.filter(h=>h.priority!=="foreground"&&h.priority!=="viewer").length,limit:roots.reduce((n,r)=>n+(Number(r.readers)||0),0)};
}
// Whether a message names this exact folder: /mnt/movies is not /mnt/movies-4k.
function activityMentionsPath(text,path){
  if(!path)return false;
  const p=String(path).replace(/\/+$/,"");
  for(let at=text.indexOf(p);at>=0;at=text.indexOf(p,at+1)){
    const next=text.charAt(at+p.length);
    if(!next||next==="/"||!/[A-Za-z0-9._-]/.test(next))return true;
  }
  return false;
}
function activityReadersMini(id){const r=activityNodeReaders(id);if(activitySourceRecovery(ACTIVITY_DATA.detail||{})===null)return '<span class="muted">unknown</span>';return r.roots.length?activityMini(r.used,r.limit):'<span class="muted">—</span>';}
function activityNodeDetailHtml(f,local){
  const W=["25%","18%","15%","20%","10%","12%"],admin=activityAdmin(),id=f.id;
  if(!f.answered)return actBox(`<div class="act-dempty">${esc(activityNodeName(id))} did not answer (${esc(activityNodeStatusText(f.status.status))}). What it is running is unknown, not idle.</div>`+actFoot("",activityNodeQueueButton(id)));
  const doing=[];
  for(const x of f.watchers){
    if(x.live){const r=x.live,sid=String(r.stop_id||"");doing.push([`<b>${esc(r.channel_number?`${r.channel_number} · ${r.programme_title||r.channel_name}`:r.channel_name)}</b>`,"Live TV",esc(r.user||""),esc(`watching ${actSpan((r.age_seconds||0)*1000)}`),actState("good","Playing"),admin&&sid?`<button class="danger" onclick='activityStopStream(${esc(JSON.stringify(id))},"live",${esc(JSON.stringify(sid))},${esc(JSON.stringify(r.channel_name||""))})'>Stop</button>`:""]);continue;}
    const de=x.de,se=activityObservedVodSession(x.session),st=activityStreamState(se),pos=se&&Number.isSafeInteger(se.reported_position_ms)?clockFromSec(se.reported_position_ms/1000):Number.isSafeInteger(de.position_ms)?clockFromSec(de.position_ms/1000):"";
    const {kind,id:stopId,node:stopNode}=activityStopHandle(de,activityRoute(de)?.worker);
    doing.push([`<b>${esc(de.title||"Stream")}</b>`,esc(`Stream · ${activityMethodLabel(de.method,se&&se.encoder||de.encoder)}`),esc([de.user,de.client].filter(Boolean).join(" · ")),esc([pos,de.delivered_bps?fmtMbps(de.delivered_bps):""].filter(Boolean).join(" · ")||"—"),actState(st&&st.cls==="bad"?"bad":st&&["hold","wait"].includes(st.cls)?"warn":"good",st&&st.cls!=="active"?st.label:"Playing"),admin&&stopId?`<button class="danger" onclick='activityStopStream(${esc(JSON.stringify(stopNode||id))},${esc(JSON.stringify(kind))},${esc(JSON.stringify(String(stopId)))},${esc(JSON.stringify(de.title||""))})'>Stop</button>`:""]);
  }
  for(const r of f.recs){const p=dvrRowPresentation(r),rid=r.recording_id||r.id,now=liveTvNowSeconds(),pct=Math.round(Math.max(0,Math.min(1,(now-r.capture_start)/Math.max(1,r.capture_end-r.capture_start)))*100);
    doing.push([`<b>${esc(r.title)}</b>`,"Recording",esc(`${liveTvClock(r.airing_start)}–${liveTvClock(r.airing_end)}`),actPbar(pct,`${pct}% · ${p.bytes}`),actState(p.label==="Recording"?"bad":p.tone==="warning"?"warn":"",p.label),r.can_stop&&!r.stop_requested_at_ms?`<button class="danger" onclick='activityStopRecording(${esc(JSON.stringify(rid))},${esc(JSON.stringify(r.title))})'>Stop…</button>`:""]);}
  for(const j of f.jobs){const p=activityJobProgressRow(j),pct=p&&p.total_bytes?Math.round(p.bytes_read/p.total_bytes*100):null;
    doing.push([`<b>${esc(j.title||activityKindLabel(j.kind))}</b>`,esc(`${activityGroupLabel(j.group)} · ${activityKindLabel(j.kind)}`),esc(activityRequestedBy(j)),pct!=null?actPbar(pct,`${pct}%${p.eta_ms!=null?` · ${actSpan(p.eta_ms)} left`:""}`):'<span class="muted">running</span>',actState("acc","Running"),admin?`<button onclick='activityJobCancel(${esc(JSON.stringify(j.id))})'>Cancel</button>`:""]);}
  const per=f.per||{};
  if(per.producing){const p=per.producing;doing.push([`<b>${esc(p.title)}</b>`,"Pre-transcode",esc(p.reason||""),actPbar(p.percent||0,`${p.percent!=null?p.percent+"% · ":""}${p.index} of ${p.total}`),actState("acc","Running"),admin?activityProducerActs({...p,node_id:p.node_id||id},false):""]);}
  for(const ow of (per.offline||[])){const send=ow.kind==="send",pct=send&&ow.bytes_total?Math.round(ow.bytes_sent/ow.bytes_total*100):ow.percent||0;
    doing.push([`<b>${esc(ow.title)}</b>`,esc(`Offline download · ${ow.target_height}p`),esc(ow.user),actPbar(pct,send?`${pct}% · ${fmtBytes(ow.bytes_sent)||"0 B"} of ${fmtBytes(ow.bytes_total)||"?"}`:`${pct}%`),actState("acc",send?"Sending":"Preparing"),admin?`<button onclick='activityStopOffline(${esc(JSON.stringify(ow.node_id||id))},${esc(JSON.stringify(ow.id))})'>Stop</button>`:""]);}
  // Each process says why it runs and how readily the kernel kills it under
  // memory pressure (its OOM score adjustment).
  const procs=(per.processes||[]).map(p=>[`${esc(p.purpose)}${p.reason?`<div class="muted" style="font-size:12px">${esc(p.reason)}</div>`:""}`,esc(p.program),esc(String(p.pid)),esc(`${p.class==="realtime"?"Playback":"Background"}${p.observed&&p.observed.nice!=null?` · nice ${p.observed.nice}`:""}${p.observed&&p.observed.io_level!=null?` · I/O ${p.observed.io_level}`:""}${p.observed&&p.observed.oom_score_adj!=null?` · OOM ${p.observed.oom_score_adj}`:""}${p.applied===false?" · priority not applied":""}`),esc(actSpan(Date.now()-p.started_at_ms)),admin&&p.stoppable?`<button class="danger" onclick='activityStopProcess(${esc(JSON.stringify(id))},${esc(JSON.stringify(p.pid))},${esc(JSON.stringify(p.purpose))})'>Stop</button>`:""]);
  const kept=(per.retained_output||[]).map(r=>[esc(r.title||"(unknown)"),esc(String(r.state||"").replace(/^./,c=>c.toUpperCase())),esc(fmtBytes(r.bytes)||"0 B"),esc(r.attached?"Being read by a stream":"Not in use"),"",admin&&r.state!=="releasing"?`<button${r.attached?' disabled title="A stream is reading this output"':""} onclick='activityReleaseRetained(${esc(JSON.stringify(id))},${esc(JSON.stringify(r.nonce))})'>Release</button>`:""]);
  const rd=activityNodeReaders(id),byRoot=new Map();
  for(const h of rd.mine){const k=h.resource_key;if(!byRoot.has(k))byRoot.set(k,{bg:0,live:0});const e=byRoot.get(k);if(h.priority==="foreground"||h.priority==="viewer")e.live++;else e.bg++;}
  const unread=(per.scans||[]).filter(sc=>sc.status&&sc.status.phase==="queued"&&sc.status.error);
  const readers=rd.roots.map(r=>{const e=byRoot.get(`source_io:root/${r.root_id}`)||{bg:0,live:0},bad=unread.find(sc=>activityMentionsPath(String(sc.status.error),r.root_path));
    return bad?[`<span class="warn">${esc(r.library_name||"Library")}</span>`,esc(r.root_path||""),`<span class="warn">Unreadable from ${esc(activityPlace())}</span>`,"—",admin?'<a class="act-btn" href="#/settings/libraries">Review locations</a>':""]
      :[esc(r.library_name||"Library"),esc(r.root_path||""),activityMini(e.bg,Number(r.readers)||0),esc(String(e.live)),""];});
  const w=f.w,taking=!w?"capacity unknown":!w.accepting_work?"not taking new work":w.heavy_available?"taking work":"taking work, heavy slots full so new heavy jobs wait";
  const status=ACTIVITY_CLUSTER.status&&(ACTIVITY_CLUSTER.status.nodes||[]).find(n=>n.membership&&n.membership.node_id===id);
  const build=status&&status.status&&status.status.build||ACTIVITY_DATA.detail.build||"";
  // Stopping intake hands new work to other nodes, so only a cluster offers it;
  // a standalone server pauses its work on the Work tab instead.
  const intake=admin&&w&&activityClustered()?`<button${activityBusy("intake:"+id)} onclick='activityNodeIntake(${esc(JSON.stringify(id))},${!w.accepting_work})'>${w.accepting_work?"Stop taking new work":"Take new work again"}</button>`:"";
  // Memory and probing limits the worker reports for its own copies and scans.
  const limits=w?[w.probe_batch_limit!=null?`probes ${w.probe_batch_limit} files at a time`:"",w.copy_memory_limit!=null?`copy memory ${fmtBytes(w.copy_memory_used||0)||"0 B"} of ${fmtBytes(w.copy_memory_limit)}`:""].filter(Boolean):[];
  // The overview lists a sample of running jobs; the node's own count is whole.
  const unlisted=Math.max(0,f.jobCount-f.jobs.length);
  const readersUnknown=activitySourceRecovery(ACTIVITY_DATA.detail||{})===null;
  return actBox(actSection("Doing now",unlisted?`${doing.length} · ${actPlural(unlisted,"more job")} not listed`:doing.length,[["What",W[0]],["Kind",W[1]],["For",W[2]],["Progress",W[3]],["State",W[4]],["",W[5],"r"]],doing,unlisted?"":`Nothing running on ${activityPlace()}.`)+(unlisted?`<div class="act-pad muted" data-key="unlisted:${esc(id)}">${esc(actPlural(unlisted,"more running job"))} not listed here. <a href="#/activity" onclick='activityShowNodeWork(${esc(JSON.stringify(id))});return false'>See them in the queue →</a></div>`:"")
    +actSection("Processes",procs.length,[["Purpose",W[0]],["Program",W[1]],["PID",W[2],"mono"],["Priority",W[3]],["Running for",W[4]],["",W[5],"r"]],procs,f.per?"No child processes.":`Not reported by ${activityPlace()}.`)
    +actSection("Kept output",fmtBytes((per.retained_output||[]).reduce((n,r)=>n+(Number(r.bytes)||0),0))||"0 B",[["Title",W[0]],["State",W[1]],["Size",W[2],"mono"],["In use",W[3]],["",W[4]],["",W[5],"r"]],kept,`Nothing kept on ${activityPlace()}.`)
    +actSection("Readers",readersUnknown?"source capacity unknown":actPlural(readers.length,"folder"),[["Library",W[0]],["Folder","33%","mono"],["Background readers",W[3]],["Live readers",W[4]],["",W[5],"r"]],readersUnknown?[]:readers,readersUnknown?"Source capacity unknown: the store has not reported reader leases recently, so who holds a library folder is not known.":"No library folders.")
    +actFoot(`${build?`Build ${build} · `:""}seen ${w?actAgo(w.observed_at_ms):"—"} · ${[taking,...limits].join(" · ")}`,`${activityNodeQueueButton(id)}${intake}`));
}
function activityNodeQueueButton(id){return `<button onclick="activityShowNodeWork(${esc(JSON.stringify(id))})">${activityClustered()?"This node’s queue →":"Its queue →"}</button>`;}
function activityShowNodeWork(id){Object.assign(ACTIVITY_UI.work,{group:"all",state:"active",node:activityClustered()?id:"",q:"",cause:null});ACTIVITY_DATA.workAt=0;activitySetTab("work");}
function activityClusterStripHtml(){
  const s=ACTIVITY_CLUSTER.status;
  if(!s)return `<div class="act-strip" style="margin-top:16px" data-key="cstrip"><div><div class="act-k">Cluster</div><div class="v">${ACTIVITY_CLUSTER.error?"Unknown":"…"}</div><div class="s">${esc(ACTIVITY_CLUSTER.error||"reading cluster status")}</div></div></div>`;
  const m=s.membership||{},cap=m.capacity||{},rep=m.replication||{},v=s.verdict||{};
  const leaderNode=(s.nodes||[]).find(n=>n.status&&n.status.raft&&n.status.raft.is_leader);
  const term=leaderNode&&leaderNode.status.raft.current_term;
  const lag=Math.max(0,...(s.nodes||[]).map(n=>n.status&&n.status.raft&&n.status.raft.apply_lag_entries||0));
  const healthy=m.availability==="high_availability"&&(!m.recovery||!m.recovery.required);
  const cell=(k,v2,sub)=>`<div><div class="act-k">${esc(k)}</div><div class="v">${v2}</div><div class="s">${sub}</div></div>`;
  return `<div class="act-strip" style="margin-top:16px" data-key="cstrip">${cell("Cluster",`<span class="act-dot ${healthy?"good":"warn"}"></span>${healthy?"Healthy":m.recovery&&m.recovery.required?"Needs recovery":"Degraded"}`,esc(`${actPlural(cap.voting_nodes||0,"voter")} · survives ${actPlural(cap.voting_failure_tolerance||0,"failure")}`))}
    ${cell("Leader",esc(leaderNode?activityNodeName(leaderNode.membership.node_id):"unknown"),esc(term!=null?`term ${term}`:""))}
    ${cell("Replication",esc(rep.health==="healthy"||rep.health==="in_sync"||!lag?"In sync":String(rep.health||"Unknown").replace(/_/g," ")),esc(`max lag ${lag}`))}
    ${cell("Safe to restart",esc(v.safe_to_restart_one&&v.candidate_node_id?activityNodeName(v.candidate_node_id):"None now"),`${v.blockers&&v.blockers.length&&!v.safe_to_restart_one?esc(v.blockers[0].message)+" · ":""}<a href="#/settings/cluster">Cluster settings →</a>`)}</div>`;
}
function activityNodesHtml(){
  activityLoadClusterStatus(PAGE_RENDER_GENERATION);
  const clustered=activityClustered(),ids=activityNodeIdsAll(),facts=ids.map(activityNodeFacts);
  const leader=(ACTIVITY_DATA.detail&&ACTIVITY_DATA.detail.leader_node_id)||(ACTIVITY_CLUSTER.status&&((ACTIVITY_CLUSTER.status.nodes||[]).find(n=>n.status&&n.status.raft&&n.status.raft.is_leader)||{}).membership||{}).node_id;
  const known=facts.filter(f=>f.fresh),sum=(a,b)=>known.reduce((n,f)=>n+Number(f.w[a]||0),0)+"/"+known.reduce((n,f)=>n+Number(f.w[b]||0),0);
  const answered=facts.filter(f=>f.answered);
  const total=clustered?`<tr class="total" data-key="total"><td><b style="margin-left:34px">All nodes</b>${known.length<facts.length?' <span class="muted" style="font-size:12px">· unknown nodes left out</span>':""}</td><td>${activityMini(...sum("heavy_in_use","heavy_limit").split("/").map(Number))}</td><td>${activityMini(...sum("software_used","software_limit").split("/").map(Number))}</td><td>${activityMini(...sum("hardware_used","hardware_limit").split("/").map(Number))}</td><td>${activityReadersMini(null)}</td><td class="mono">${answered.reduce((n,f)=>n+f.watchers.length,0)}</td><td class="mono">${answered.reduce((n,f)=>n+f.recs.length,0)}</td><td class="mono">${answered.reduce((n,f)=>n+f.jobCount,0)}</td><td class="mono">${esc(fmtBytes(answered.reduce((n,f)=>n+(f.kept||0),0))||"0 B")}</td></tr>`:"";
  const missing=facts.length-answered.length;
  return `${clustered?activityClusterStripHtml():""}<section class="act-lane" style="margin:16px 0 0" data-key="lane:nodes"><div class="act-lanehead"><h2>${clustered?"Nodes":"Server"}</h2><small>${clustered?`${answered.length} of ${facts.length} answered`:"this server"}</small><span class="sp"></span>${actXall()}</div>
    <table class="act-ntable"><thead><tr><th style="width:26%">${clustered?"Node":"Server"}</th><th>Heavy work</th><th>CPU threads</th><th>GPU sessions</th><th>Readers</th><th>Viewers</th><th>Recording</th><th>Jobs</th><th>Kept output</th></tr></thead><tbody>${facts.map(f=>activityNodeRowHtml(f,leader)).join("")}${total}</tbody></table></section>
    <p class="muted" style="font-size:12.5px;margin-top:12px">Click a row to open or close it. What you opened stays open through refreshes. A yellow bar means that resource is full${clustered?" on that node":""}. CPU threads are reserved, not measured load.${clustered?` A node that hasn’t reported in 30 s shows “unknown” and is left out of the totals; it is never shown as idle.${missing?` ${actPlural(missing,"node")} did not answer.`:""}`:""}</p>`;
}
