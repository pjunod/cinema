"use strict";
// ---- cluster membership --------------------------------------------------
// The operator's whole view of who is in this cluster, over the admin-only node
// API. It adds no endpoint and decides no membership policy: the server refuses
// what it refuses, and this renders the refusal in words somebody can act on.
//
// The one thing this panel must never do is present two voters as redundancy.
// docs/cluster/CLUSTERING-PLAN.md §7.2 makes two-node HA a stated non-goal because two
// voters need *both* machines for every write and therefore survive no failure
// — strictly worse than one node, while looking like an upgrade. A settings
// screen is the surface most likely to imply otherwise, so the wording below is
// the deliverable, not decoration around the API fields.
//
// Loaded only when this tab is opened. The overwhelmingly common install is one
// SQLite box where the endpoint answers `membership_unavailable`; spending an
// admin request on every Settings visit to learn that would be noise.
let CLUSTER_LOADED=false;
// When /cluster/status last left the server, so the Cluster tab can keep it
// fresh without a timer of its own. Every path that stores a new aggregate
// stamps this; the tick reads it. See clusterOpsInterval().
let CLUSTER_OPS_FETCHED_AT=0;
// Receipt age is browser-local and monotonic. The daemon's aggregate timestamp
// belongs to another wall clock, while adding a client timestamp to the JSON
// object would leak UI-only metadata into projections and support exports.
const CLUSTER_OPS_RECEIVED_AT=new WeakMap();
// The last removal refusal, held so its sentence stays readable. A toast is
// 2.2 seconds and these answers are paragraphs.
let CLUSTER_REFUSAL=null;
let CLUSTER_LEAVING=false;
// A minted join token lives here and nowhere else — never localStorage, never
// the URL, never a log. Until it is redeemed or expires it is the complete
// authority to join a node to this cluster (docs/SECURITY.md), so it is held
// for exactly as long as the panel showing it is on screen, and dropped on tab
// change and on every re-entry into Settings.
let CLUSTER_TOKEN=null;
// Which rail rows have their membership control showing. Module state, never
// storage: a credential surface must not reopen itself on the next visit, and a
// fresh page is always collapsed. Because it is state rather than markup, a
// repaint cannot yank the form shut under someone mid-mint.
let CLUSTER_RAIL_EXPANDED=[];
// Which node rows have their drawer open. Module state like the rail's
// expansions, so a status repaint redraws them open; never written to storage,
// and dropped when the operator leaves the section.
let CLUSTER_OPEN_NODES=[];
// Which Cluster features rows are expanded. Module state for the same reason:
// a repaint redraws them open, and nothing is written to storage.
let CLUSTER_OPEN_FEATURES=[];
// Which rows of the lower cards the operator opened or closed, by row id. A row
// with something to report (a restart blocker, a storage fault) opens by
// itself; closing it holds until what it reports changes.
let CLUSTER_ROW_OPEN={};
// What the last address check said, and the saved settings it was about.
let PUBLIC_URL_CHECK=null;
function forgetJoinToken(){ CLUSTER_TOKEN=null; CLUSTER_REFUSAL=null; CLUSTER_RAIL_EXPANDED=[]; }
async function loadCluster(){
  const generation=PAGE_RENDER_GENERATION;
  SETTINGS_LOADED.delete("cluster"); CLUSTER_LOADED=false;
  await loadSettingsKey("cluster",generation);
  if(settingsCurrent(generation,"cluster")) renderSettings();
}
// The model in cluster-panel.js never reaches for a global: the shell's own
// escaping and formatting helpers are passed to it. One `esc` implementation,
// one escaping contract to review, and the module loads under Node with no
// setup at all.
function clenv(){ return {esc,fmtAgo,fmtBytes}; }
// /cluster/status is a bounded direct fan-out that probes every voter, so it is
// not a 2s reading. Fifteen seconds is slow enough that the probe cost stays
// where it was measured and fast enough that a rail row cannot state a verdict
// off a nine-minute-old sample. The restart flow, which does need 2s freshness,
// keeps its own poll and stamps this clock as it goes.
function clusterOpsInterval(){ return 15000; }
function clusterOpsStamp(){ CLUSTER_OPS_FETCHED_AT=Date.now(); }
function clusterOpsDue(){ return Date.now()-CLUSTER_OPS_FETCHED_AT>=clusterOpsInterval(); }
function clusterOpsReceived(ops){
  if(ops&&typeof ops==="object") CLUSTER_OPS_RECEIVED_AT.set(ops,performance.now());
  return ops;
}
function clusterOpsElapsed(ops){
  if(!ops||typeof ops!=="object") return 0;
  const receivedAt=CLUSTER_OPS_RECEIVED_AT.get(ops);
  return receivedAt===undefined?0:Math.max(0,performance.now()-receivedAt);
}
// A modal is a decision in progress. renderSettings() rewrites the tab, and the
// force-election dialog lives in that markup, so repainting under it would close
// it mid-sentence.
//
// What the panel holds in SETTINGS_DATA is therefore exactly what it painted: a
// sample that arrives while a dialog is open is dropped rather than stored, so
// the next collection sees the same difference and pays the repaint then. One
// invariant — never store what you did not paint — instead of a second copy of
// the payload for the screen to drift from.
function clusterRepaintDeferred(){
  return Boolean(document.querySelector(".clusterwrap dialog[open]"));
}
// renderSettings() rewrites the whole tab. Open drawers, the expansions and the
// join token are module state and come back on their own; what lives only in
// the markup — every select and input the operator has touched, and which of
// them has focus — is captured here and put back. Every repaint path on this
// tab goes through here so all of them behave the same way. Text selection
// cannot be preserved across innerHTML at all — which is exactly why repaints
// are change-driven rather than periodic.
function repaintClusterPreserving(paint){
  const controls=clusterControlValues();
  const active=document.activeElement;
  const focused=active&&active.id&&active.closest&&active.closest(".clusterwrap")?active.id:null;
  paint();
  clusterRestoreControlValues(controls);
  if(focused){
    const again=document.getElementById(focused);
    if(again&&again!==document.activeElement&&again.focus) again.focus({preventScroll:true});
  }
}
// Every choice the operator has made in this panel that lives only in the
// markup: the token's lifetime and role, the log level, the auto-refresh box.
// A repaint rebuilds them from their defaults, so a status refresh arriving
// between choosing "1 hour · read worker" and clicking Create would silently
// mint a ten-minute VOTER token. Captured by id and put back.
function clusterControlValues(){
  const values=[];
  document.querySelectorAll(".clusterwrap select[id],.clusterwrap input[id]").forEach(control=>{
    values.push({id:control.id,value:control.value,checked:control.checked});
  });
  return values;
}
function clusterRestoreControlValues(values){
  (values||[]).forEach(saved=>{
    const control=document.getElementById(saved.id);
    if(!control) return;
    if(control.type==="checkbox"||control.type==="radio") control.checked=saved.checked;
    else if(saved.value!==undefined&&saved.value!==null) control.value=saved.value;
  });
}
// The readings that move without a new fetch. When neither projection has
// changed there is no repaint, so these cells are patched on their own, on
// every tick; without it the rows whose only job is freshness would say "now"
// (or "4m ago") indefinitely.
function patchClusterReadingAge(){
  const data=SETTINGS_DATA||{};
  const cell=document.getElementById("cldb-reading-age");
  if(cell) cell.innerHTML=PlurxClusterPanel.clusterReadingAge(clenv(),data.cluster,data.clusterOps);
  const sampled=document.getElementById("cl-sampled");
  if(sampled) sampled.textContent=PlurxClusterPanel.clusterSampledText(data.clusterOps);
  const observed=document.getElementById("clfeat-observed");
  const features=data.clusterFeatures;
  if(observed&&features&&features.generated_unix) observed.textContent=`Observed ${fmtAgo(features.generated_unix)}`;
  const cluster=data.cluster;
  if(!cluster||cluster.unavailable) return;
  const converged=document.getElementById("cldb-converged");
  const at=cluster.replication&&cluster.replication.last_converged_at;
  if(converged&&at) converged.textContent=fmtAgo(at);
  const nodes=cluster.nodes||[];
  document.querySelectorAll("[data-clhb]").forEach(el=>{
    const n=nodes.find(row=>row.node_id===el.getAttribute("data-clhb"));
    if(!n) return;
    if(el.tagName==="TD") el.innerHTML=PlurxClusterPanel.clusterNodeCells(clenv(),n,data.clusterOps).heartbeat.text;
    else el.textContent=n.last_seen_at?fmtAgo(Math.floor(n.last_seen_at/1000)):"never";
  });
}
// One node's drawer: the three ledgers that used to be its card — membership,
// Raft and WAL, snapshot and media — then that node's own actions. Every
// reading is the direct status's; the roster's heartbeat is never a
// substitute for a direct peer sample, so an unobserved node says so instead.
function clusterNodeLedger(title,rows){
  return `<div><h4>${title}</h4><dl class="kvgrid">${rows.map(([label,value])=>`<dt>${label}</dt><dd>${value}</dd>`).join("")}</dl></div>`;
}
function clusterNodeDrawer(n,cluster,ops){
  const P=PlurxClusterPanel;
  const unknown=`<span class="muted">unknown</span>`;
  const ago=ms=>ms?esc(fmtAgo(Math.floor(ms/1000))):"";
  const lag=n.apply_lag_entries==null?"unavailable":`${n.apply_lag_entries} entr${n.apply_lag_entries===1?"y":"ies"}`;
  const membership=[["Node ID",`<span class="clmono">${esc(n.node_id)}</span>`],["Raft ID",esc(String(n.raft_id))],
    ["Advertised",n.advertised_host?esc(n.advertised_host):unknown],
    ["Heartbeat",`${n.reachable?`<span class="clgood">fresh</span>`:`<span class="clbad">stale</span>`} · <span data-clhb="${esc(n.node_id)}">${n.last_seen_at?ago(n.last_seen_at):"never"}</span>`],
    ["Apply lag",esc(lag)]];
  const transport=P.clusterTransportExplanation(ops,n.raft_id,n.bounded_read_ready,clusterOpsElapsed(ops));
  const seen=transport.observation;
  const transportText=seen
    ? `${esc(transport.text)} · observer ${esc(String(seen.observing_node_id))} · ${esc(P.clusterOperationAge(seen.sample_age_ms))}`
    : `<span class="muted">${esc(transport.text)}</span>`;
  const row=P.clusterDirectOperationRow(ops,n.node_id), s=row&&row.observation==="answered"?row.status:null;
  let body;
  if(!s){
    const why=!ops?"Collecting direct process, serving, Raft, WAL, snapshot, media, and build evidence…"
      :ops.unavailable?"Direct status is unavailable. Keep every available voter running and retry status above."
      :`Not observed · ${esc(P.clusterObservationReason(row&&(row.error_class||row.observation)||"not_observed"))}. Membership heartbeat state is not a substitute for a direct peer sample.`;
    body=`${clusterNodeLedger("Membership",membership)}${clusterNodeLedger("Raft &amp; WAL",[["Direct status",`<span class="${ops&&!ops.unavailable?"clbad":"muted"}">${why}</span>`]])}${
      clusterNodeLedger("Snapshot &amp; media",[["Transport",transportText]])}`;
  }else{
    const raft=s.raft||{}, wal=s.wal&&s.wal.snapshot, snap=s.snapshot||{}, media=s.media||{};
    const known=value=>value!==null&&value!==undefined;
    const num=value=>known(value)?esc(String(value)):unknown;
    const wire=P.clusterWireFacts(ops,n.node_id), skew=P.clusterWireSkew(ops);
    const raftRole=raft.is_leader===true?"Leader":raft.is_leader===false?"Follower":"Unknown role";
    membership.push(
      ["Process",s.process&&s.process.live?`<span class="clgood">live</span> · ${esc(P.clusterOperationAge(row.sample_age_ms))}`:`<span class="clbad">not live</span>`],
      ["Serving",s.serving&&s.serving.ready?`<span class="clgood">ready</span>`:`<span class="clbad">fenced: ${esc(P.clusterOperationReason(s.serving&&s.serving.reason))}</span>`],
      ["Protocol",`${num(s.protocol_min)}–${num(s.protocol_max)} · ${wire.protocol===null?`<span class="clwarn">media protocol unreported</span>`:`media protocol ${esc(String(wire.protocol))}`}${
        skew.protocolSkew?` · <span class="clbad">Protocol skew: ${esc(skew.protocols.join(" / "))} — placement splits into cohorts</span>`:""}`],
      ["Build",`<span class="clmono">${esc(s.build)}</span>`]);
    const walHealthy=P.clusterWalHealthy(wal);
    const raftRows=[
      ["Raft",raft.sample_valid&&raft.watermark_valid
        ? `${raftRole} · term ${num(raft.current_term)} · lag ${known(raft.apply_lag_entries)?esc(String(raft.apply_lag_entries)):"unknown"}`
        : `<span class="clbad">${raftRole} · stale or incomplete proof</span>`],
      ["Applied / commit",`${num(raft.applied_index)} / ${num(raft.commit_index)}`],
      ["Raft sample",`${esc(P.clusterOperationAge((raft.sample_age_seconds||0)*1000))}; watermark ${esc(P.clusterOperationAge(raft.watermark_age_millis))}`],
      ["WAL",wal?`<span class="${walHealthy?"clgood":"clbad"}">${esc(P.clusterOperationReason(wal.state))}</span> · ${esc(String(wal.segment_count))} segment${wal.segment_count===1?"":"s"} · ${esc(fmtBytes(wal.allocated_bytes)||"0 B")}`:`<span class="clbad">unavailable</span>`],
      ["Durable index",wal&&known(wal.last_durable_index)?esc(String(wal.last_durable_index)):unknown],
      ["Retained / purged",wal?`${known(wal.first_retained_index)?esc(String(wal.first_retained_index)):"unknown"} / ${known(wal.last_purged_index)?esc(String(wal.last_purged_index)):"none"}`:unknown],
      ["Last WAL sync",wal&&wal.last_sync_unix_ms?ago(wal.last_sync_unix_ms):unknown],
      ["Last WAL error",esc(wal&&wal.last_error?wal.last_error.message:"none")],
      ["Last recovery",esc(wal&&wal.last_recovery?`${wal.last_recovery.operation}: ${wal.last_recovery.outcome}`:"none observed")]];
    const db=known(snap.db_bytes)?esc(fmtBytes(snap.db_bytes)||"0 B"):unknown;
    const sessions=Number(media.local_active_sessions||0);
    const snapshotRows=snap.available?[
      ["Database",db],
      ["Last snapshot",snap.last_build_outcome?`build ${esc(snap.last_build_outcome)} · ${snap.last_build_unix_ms?ago(snap.last_build_unix_ms):"at unknown time"}`:"none observed"],
      ["Snapshot totals",`build ${esc(String(snap.build_ok_count||0))} ok / ${esc(String(snap.build_error_count||0))} error; install ${esc(String(snap.install_ok_count||0))} ok / ${esc(String(snap.install_error_count||0))} error`],
      ["Last install",snap.last_install_outcome?`${esc(snap.last_install_outcome)} · ${snap.last_install_unix_ms?ago(snap.last_install_unix_ms):"at unknown time"}`:"none observed"]]
      : [["Snapshot",`<span class="clbad">unavailable</span>`]];
    snapshotRows.push(
      ["Streams owned",`${esc(String(sessions))} · ${media.drained?"drained":"draining"}`],
      ["Placement",clusterNodePlacementFact(n,ops,wire,unknown)],
      ["Transport",transportText],
      ["Direct play","unknown here — drain proxy connections separately"]);
    body=`${clusterNodeLedger("Membership",membership)}${clusterNodeLedger("Raft &amp; WAL",raftRows)}${clusterNodeLedger("Snapshot &amp; media",snapshotRows)}`;
  }
  return `<div class="cldrawer">${body}<div class="cldraweract">${clusterNodeActionsHtml(n,cluster,ops)}</div></div>`;
}
// A node that cannot admit work refuses every grant however eligible its
// advertisement looks, so its own admission verdict comes first.
function clusterNodePlacementFact(n,ops,wire,unknown){
  const admission=wire.admission||PlurxClusterPanel.clusterNodeAdmission((SETTINGS_DATA||{}).clusterFeatures,ops,n.node_id);
  const refused=PlurxClusterPanel.clusterAdmissionText(admission);
  if(refused) return `<span class="clbad">Not an eligible worker: ${esc(refused)}</span>`;
  return wire.eligible===null?unknown:wire.eligible?`<span class="clgood">eligible owner</span>`:`<span class="clwarn">not an owner: ${esc(wire.reason||"unknown")}</span>`;
}
// The action row. A blocked action shows its reason beside it; a blocked
// expansion renders no expansion (its reason is its whole content).
function clusterNodeActionsHtml(n,cluster,ops){
  const actions=PlurxClusterPanel.clusterNodeActions(clenv(),cluster,ops,n);
  const local=n.node_id===cluster.local_node_id;
  const why=a=>a.blocked&&a.reason?`<span class="clwhy">${a.reason}</span>`:"";
  // Each action is one item, its button and its reason together, so a wrap
  // never parts a blocked button from the sentence that explains it.
  const item=(a,html,cls="")=>`<span class="clactitem${cls}">${html}${why(a)}</span>`;
  const lead=local?"":`<span class="clwhy">Maintenance and restart run from the node itself.</span>`;
  const plain=actions.filter(a=>!a.destructive).map(a=>item(a,a.html)).join("");
  let first=true;
  const destructive=actions.filter(a=>a.destructive).map(a=>{
    const cls=first?" clpush":""; first=false;
    if(a.expand!=="leave") return item(a,a.html,cls);
    const open=!a.blocked&&CLUSTER_RAIL_EXPANDED.indexOf("leave")!==-1;
    const button=`<button class="danger sm" ${a.blocked?"disabled":`aria-controls="clexp-leave" aria-expanded="${open}"`} onclick="toggleClusterExpansion('leave')">${open?"Hide":"Leave cluster…"}</button>`;
    return `${item(a,button,cls)}${a.blocked?"":`<div class="clexpansion" id="clexp-leave"${open?"":" hidden"}>${leavePanel(cluster.local_node_id)}</div>`}`;
  }).join("");
  return `${lead}${plain}${destructive}`;
}
// The nodes table: one row per member, every column a direct reading, a dash
// where there is none. A real table in the .adminwrap conventions, so the
// phone-width rules reflow each row into a labelled card. It grows with the
// roster; nothing here scrolls inside the page.
function clusterTone(tone){ return tone==="good"?"clgood":tone==="warn"?"clwarn":tone==="bad"?"clbad":""; }
function clusterNodeTableRow(n,cluster,ops){
  const cells=PlurxClusterPanel.clusterNodeCells(clenv(),n,ops);
  const open=CLUSTER_OPEN_NODES.indexOf(n.node_id)!==-1;
  const id=esc(n.node_id);
  const role=n.is_voter
    ? `<span class="pill acc">voter</span>`
    : n.role==="voter"
      ? `<span class="pill" title="Admitted as a voter and currently joining or catching up. It is not counted toward quorum until Raft commits its vote.">joining voter</span>`
      : `<span class="pill" title="A non-voting capacity role. A learner receives replication and may serve gated work; explicit promotion adds its vote only after catch-up and storage preflight.">learner</span>`;
  const pills=`${n.is_leader?`<span class="pill acc">Leader</span>`:""}${n.node_id===cluster.local_node_id?`<span class="pill">This node</span>`:""}${
    n.removal_pending?`<span class="pill warn">Removal pending</span>`:""}${!n.is_voter&&n.role==="learner"&&n.bounded_read_ready?`<span class="pill ok">read worker</span>`:""}`;
  const cell=(label,c,attrs="")=>`<td data-label="${label}" class="num${c.tone?` ${clusterTone(c.tone)}`:""}"${attrs}>${c.text}</td>`;
  const status=cells.status;
  return `<tr class="clrow${open?" setopen":""}${n.reachable?"":" stale"}" id="clrow-${id}" data-node="${id}" onclick="clusterRowClick(event,this)">
    <td class="clname"><button type="button" class="clnodebtn" data-node="${id}" aria-expanded="${open}" aria-controls="cldrawer-${id}" onclick="toggleClusterNode(this)"><span class="clchev" aria-hidden="true">${open?"▾":"▸"}</span><span class="clhost">${esc(n.hostname||n.node_id)}</span></button>${pills}${
      n.advertised_host?`<div class="clsub">${esc(n.advertised_host)}</div>`:""}</td>
    <td data-label="Role">${role}</td>
    <td data-label="Status"${status.why?` title="${esc(status.why)}"`:""}><span class="cldot ${status.tone}"></span><span class="${clusterTone(status.tone==="good"?"":status.tone)}">${esc(status.label)}</span></td>
    ${cell("Heartbeat",cells.heartbeat,` data-clhb="${id}"`)}${cell("Raft",cells.raft)}${cell("WAL",cells.wal)}${cell("Database",cells.database)}${cell("Streams",cells.streams)}${cell("Build",cells.build)}</tr>
    <tr class="setdrawer" id="cldrawer-${id}" data-node="${id}"${open?"":" hidden"}><td colspan="9">${clusterNodeDrawer(n,cluster,ops)}</td></tr>`;
}
function clusterNodesCard(cluster,ops){
  const nodes=cluster.nodes||[];
  const voters=nodes.filter(n=>n.is_voter).length, others=nodes.length-voters;
  const add=PlurxClusterPanel.clusterAddNodeAction(clenv(),cluster);
  const open=!add.blocked&&CLUSTER_RAIL_EXPANDED.indexOf("add")!==-1;
  return `<section class="clcard" id="cluster-nodes"><div class="clcardhead"><h2>Nodes<small>${nodes.length} member${nodes.length===1?"":"s"} · ${voters} voter${voters===1?"":"s"} · ${others} learner${others===1?"":"s"}</small></h2>
      <div class="row">${add.blocked?`<span class="clwhy">${add.reason}</span>`:""}<button class="ghost sm" ${add.blocked?"disabled":`aria-controls="clexp-add" aria-expanded="${open}"`} onclick="toggleClusterExpansion('add')">${open?"Hide":"+ Add node"}</button></div></div>
    ${add.blocked?"":`<div class="clexpansion" id="clexp-add"${open?"":" hidden"}>${joinPanel()}</div>`}
    ${nodes.length?`<table class="clnodetable"><thead><tr><th>Node</th><th>Role</th><th>Status</th><th>Heartbeat</th><th>Raft</th><th>WAL</th><th>Database</th><th>Streams</th><th>Build</th></tr></thead>
      <tbody id="cluster-node-list">${nodes.map(n=>clusterNodeTableRow(n,cluster,ops)).join("")}</tbody></table>`
      :`<div class="empty">No node records yet.</div>`}</section>`;
}
// Opening a drawer is state, not a repaint: the row and its drawer flip in
// place and the module state records it, so the next status repaint draws it
// open again. More than one may be open. The control is the Node cell's
// button, so the keyboard and a screen reader get a real one.
function toggleClusterNode(button){
  const id=button&&button.getAttribute("data-node");
  if(!id) return;
  const open=CLUSTER_OPEN_NODES.indexOf(id)===-1;
  CLUSTER_OPEN_NODES=open?CLUSTER_OPEN_NODES.concat([id]):CLUSTER_OPEN_NODES.filter(node=>node!==id);
  const drawer=document.getElementById("cldrawer-"+id);
  if(drawer) drawer.hidden=!open;
  const row=document.getElementById("clrow-"+id);
  if(row) row.classList.toggle("setopen",open);
  button.setAttribute("aria-expanded",String(open));
  const chev=button.querySelector(".clchev");
  if(chev) chev.textContent=open?"▾":"▸";
}
// A click anywhere else on the row is the same toggle — unless it landed on a
// control of its own, or it ended a text selection (copying a hostname).
function clusterRowClick(event,row){
  const target=event&&event.target;
  if(target&&target.closest&&target.closest("button,a,input,select,label")) return;
  const selection=typeof getSelection==="function"?getSelection():null;
  if(selection&&!selection.isCollapsed&&String(selection).trim()) return;
  const button=row.querySelector(".clnodebtn");
  if(button) toggleClusterNode(button);
}
// Recovery is the most severe thing this page can say, so it leads the alert
// slot. The voter list is the table's now; this keeps the arithmetic, the
// sentence and the controls.
function clusterRecoveryAlert(cluster,recovery,active,ops){
  const voters=(cluster.nodes||[]).filter(n=>n.is_voter);
  const maintenanceActive=Boolean(active);
  const electionCandidate=voters.some(n=>n.reachable&&n.apply_lag_entries===0&&!n.removal_pending);
  const electionReady=recovery.quorum_available&&electionCandidate&&!maintenanceActive;
  const title=recovery.quorum_available?"Leader election required":"Recovery required";
  const recoverySummary=recovery.quorum_available
    ? maintenanceActive
      ? "A voter majority is reachable, but maintenance is still active. Restore and resume the fenced target before requesting an election."
      : "A voter majority is reachable, but no leader is currently elected. A bounded election is safe to request."
    : "The voter majority cannot be proved. Normal cluster mutations are locked.";
  const maintained=active?`<p><b>Restore the maintenance target first: ${esc(active.hostname||active.node_id)}.</b> Its durable work fence is still active. Start this original node with its existing data and identity, then open it directly to verify catch-up and local drain before resuming service.</p>${clusterMaintenanceProgress(active,ops,cluster.local_node_id,true)}`:"";
  const actions=recovery.quorum_available
    ? `<button class="ghost sm" ${electionReady?"":"disabled"} onclick="openElectionDialog()">Force election…</button>`
    : `<button class="ghost sm" onclick="downloadClusterSupportBundle(this)">Export support bundle</button>
      <button class="ghost sm" onclick="downloadClusterDiagnostics()">Download roster snapshot</button>
      <button class="ghost sm" onclick="toggleRecoveryChecklist(this)">Preservation checklist</button>
      <button class="ghost sm" disabled title="Raft cannot elect a leader without quorum">Force election unavailable without quorum</button>`;
  const guidance=recovery.quorum_available?`<p>A healthy caught-up voter will campaign. Raft still requires the reachable majority and chooses the winner.</p>`:`<p>Restore any missing original voter with its existing data directory and identity. Do not initialize a replacement cluster over these files.
      This release does not support force-reconfiguring around lost voters. Preserve every surviving data directory before taking any recovery action.</p>
    <div id="clpreserve" class="hint" hidden>Stop writes, copy each surviving data directory independently, record node IDs and Raft IDs, and keep the originals untouched until recovery is verified.</div>`;
  return `<div class="clalert bad" role="status"><div><b>${title}: ${recovery.reachable_voters} voter${recovery.reachable_voters===1?"":"s"} reachable, ${recovery.required_voters} needed for quorum.</b> ${recoverySummary}
    ${guidance}${maintained}</div><div class="row">${actions}</div></div>`;
}
// The four steps a maintenance target walks through, inline, then the state
// they add up to and the one control that ends it.
function clusterMaintenanceProgress(active,ops,localNodeId,recovering=false){
  const direct=PlurxClusterPanel.clusterDirectMaintenanceStatus(ops,active.node_id);
  const media=direct&&direct.media;
  const sessions=media?Number(media.local_active_sessions||0):Number(active.active_media_sessions||0);
  const directReady=PlurxClusterPanel.clusterMaintenanceReady(active,ops);
  const resumeReady=PlurxClusterPanel.clusterMaintenanceResumeReady(active,ops);
  const localTarget=active.node_id===localNodeId;
  const step=(done,text)=>`<span class="${done?"done":"wait"}">${text}</span>`;
  return `<div class="clalertsteps">${step(active.maintenance_acknowledged,"Target acknowledged the replicated work fence")}${
      step(!active.is_leader,"Leadership is on another voter")}${
      step(active.reachable&&active.apply_lag_entries===0,"Node is reachable and fully caught up")}${
      step(media&&media.drained&&Number(media.admissions_in_flight||0)===0,`Direct process work drained (${sessions} local operation${sessions===1?"":"s"})`)}</div>
    <div class="clalertnext"><b>${directReady?"Ready to update, reboot, or resume.":resumeReady&&active.is_leader?"Ready to hand off leadership and resume.":recovering?"Restore this fenced node.":"Keep the node running while it drains."}</b>
      <button class="sm" ${localTarget&&resumeReady?"":"disabled"} title="${localTarget?"Direct drain proof is required.":"Open the maintenance target directly to resume it."}" onclick='setNodeMaintenance(${esc(JSON.stringify(active.node_id))},false)'>Resume service</button></div>`;
}
function clusterMaintenanceAlert(active,ops,localNodeId){
  return `<div class="clalert" role="status"><div><b>Maintenance in progress on ${esc(active.hostname||active.node_id)}${active.node_id===localNodeId?" (this node)":""}.</b>
    Membership changes are locked until it resumes. The fence survives a process restart; resume only from the target node.
    ${clusterMaintenanceProgress(active,ops,localNodeId)}</div></div>`;
}

// ---- cluster settings ----------------------------------------------------
// The saved cluster-wide choices, as one list with one Save. Each row is one
// line; its readiness chip counts what the server reported, and expands in
// place to the long description and one line per requirement with the
// server's evidence verbatim. Readiness is advisory: it never disables a
// switch or the Save. Each graduated from Developer on 2026-10-10; the
// sentences below are the ones those cards carried.
// A function rather than a bare const so the definitions travel with the
// painters that read them (tests borrow declarations, not free statements).
function clusterSettingRows(){ return [
  {id:"cluster-placement-enabled",key:"cluster_media_pool_enabled",title:"Remote media placement",
    line:"Start new streams on any compatible worker with spare capacity.",
    more:"Existing sessions keep their owner; new sessions can use another worker. Unknown performance measurements affect ranking only. Streams continue through their existing ingress proxy, so ingress bandwidth is still used. Requirements are advisory and never prevent saving.",
    item:"adaptive_remote_placement",reqs:[
      ["remote_grant_policy","Cluster clock admits a cross-node grant","Adaptive create considers a peer when clock evidence supports the grant."]],
    chip:()=>clusterPlacementEvidenceNow().chip,
    checks:(settings,readiness)=>clusterPlacementChecks(settings,readiness)},
  {id:"cluster-takeover-enabled",key:"cluster_session_takeover_enabled",title:"Session takeover",child:true,
    line:"Let another worker pick up an expired session."},
  {id:"bounded-catalogue-reads",key:"bounded_replica_reads",title:"Local catalogue reads",defaultOn:true,
    line:"Serve browsing from each replica while its consistency proof is fresh.",
    more:"Uses each replica for browsing when its current consistency proof permits it, and falls back to authority when a replica is stale or a watch-write position is unknown. Saving this preference does not require a readiness result.",
    item:"bounded_catalogue_reads",reqs:[
      ["replica_proof","Fresh replica proof","The current term, quorum watermark and apply lag are checked for each read."],
      ["watch_floor","Watch state consistency","The web client carries its latest acknowledged watch-write position across nodes for 60 seconds. Other clients retain authority reads until they implement the same echo."]]},
  {id:"cluster-clock-enforced",key:"cluster_clock_guard_enforced",title:"Enforce clock guard",
    line:"Refuse takeover, expiry scans and membership changes when peer clocks can't be bounded to 2 s.",
    more:"When on, session takeover, the expired-session scan, membership changes and /readyz are refused while clock evidence is unknown or above 2,000 ms. When off, offsets are still measured and what would have been refused is counted. Startup is never refused. Requirements are advisory and never prevent saving, in either direction.",
    item:"cluster_clock",reqs:[
      ["coverage","Every voter reachable and observed","Every committed remote voter must answer a fresh authenticated probe. A learner that does not answer is reported but not required; a learner beyond the bound refuses only the takeover of its own sessions and its own promotion."],
      ["upper_bound","Worst observed offset within 2 s","Absolute offset plus uncertainty over voters; an unknown member has no numeric offset."],
      ["ntp","NTP running on every node","Check chronyd or systemd-timesyncd on each node; this server cannot see them."],
      ["consequence","What enforcement refuses","While enforced, one down voter blocks takeover, the expiry scan and membership changes on every node until it returns or is removed. A down or out-of-bound learner blocks only the takeover of its own sessions and its own promotion, until it returns, is back within the bound, or is removed."]]},
  {id:"subcluster",key:"subtitle_cluster_sources",title:"Shared subtitle tracks",
    line:"Copy a verified track from a peer instead of extracting it again.",
    more:"Joins one cluster extraction and copies a verified track from a peer. Applies to new subtitle flights. Your saved choice controls use; the checks below only advise and never disable the switch or override your saved choice.",
    item:"subtitle_cluster_sources",reqs:[
      ["schema_v47","All voters support schema 47","Deploy schema 47 on every voter before enqueuing the subtitle-source component."],
      ["reachable_peer","A media peer is reachable","A holder can serve verified tracks over the authenticated private media route."],
      ["local_cache","The subtitle store is local","Keep staging and stored tracks on a local filesystem."],
      ["free_space","The store has room","Leave capacity for stored tracks and a publish stage."]]},
  {id:"present-nodes",key:"cluster_present_nodes",title:"Show individual nodes",standalone:true,
    line:"Let clients see and choose each cluster node. Off shows one server.",
    more:"Applies on every node without a restart. Plex-compatible clients such as Kodi show the nodes instead of the server while this is on, and need the server chosen again after a change. The cluster's first node keeps the server's own identifier, so clients already using the server stay on that node. While this is on, the public address below does not redirect the web app."},
  {id:"cluster-transport-recovery",title:"Transport recovery",always:true,
    line:"Resumes interrupted cluster transfers.",
    more:"Automatic on clustered nodes; no enable switch is required. Safe use is a deployment decision, not a code gate: keep a ready voter majority, deploy one node at a time, and expose the cluster API only on the trusted cluster network. Readiness is advisory.",
    item:"cluster_transport_recovery",reqs:[
      ["recovery_budgets","Recovery budgets","Keep chunk, whole-transfer, final-install, startup, and container-health allowances aligned. Defaults are 30 s, 1,200 s, and 120 s; measured state size may require a longer final-install allowance."],
      ["cluster_api_advertised","Authenticated diagnostics","Every node must advertise its private Hiqlite API address, share the cluster API credential, and keep /cluster/transport/sqlite off the public Internet."],
      ["cache_revocation_capability","Cache revocation","Every member of the exact committed configuration must prove the capability in its current heartbeat before cache-only recovery authorization opens."],
      ["recovery_receipt","Recovery receipt","Qualify the real-TLS 3 MiB transport matrix, acknowledged writes, and twenty learner plus twenty voter recovery cycles before fleet rollout."]]},
]; }
// The switches this server has a use for. Without a cluster that is only the
// one that also stops the public address redirect.
function clusterSettingRowsShown(d){
  const rows=clusterSettingRows();
  return settingsClusterEnabled(d)?rows:rows.filter(row=>row.standalone);
}
// The placement row's checks. Worker resources and Peer placement activity
// carry each node's own evidence from the features report (and, for
// admission, the operations snapshot); without it they keep what an older
// server reports — "checked for each start", and the readiness row.
function clusterPlacementEvidenceNow(){
  const data=SETTINGS_DATA||{};
  const nodes=(data.cluster&&!data.cluster.unavailable&&data.cluster.nodes)||[];
  return PlurxClusterPanel.clusterPlacementEvidence(PlurxClusterPanel.clusterFeaturesNamed(data.clusterFeatures,data.cluster),data.clusterOps,nodes,clusterFeatureClock);
}
function clusterPlacementChecks(settings,readiness){
  const evidence=clusterPlacementEvidenceNow();
  const activityTitle="Peer placement activity";
  const activityDetail="Placements, admission refusals, worker failures, clock skips and refused grants, counted on every node since it started.";
  const reported=devReadinessRow(readiness,"adaptive_remote_placement","remote_placements");
  return [
    {title:"Peer protocol observations",status:settings.cluster_media_pool_ready?"met":"unmet",
      evidence:settings.cluster_media_pool_ready?"met":"not fully met",
      detail:"Compatible reachable peers are considered individually. A stale or older peer never disables the other workers."},
    Object.assign({title:"Worker resources",status:null,evidence:"checked for each start",
      detail:"A selected worker needs the requested codecs, readable source, writable scratch space, an available hardware or CPU reservation, and known admission capacity."},
      evidence.worker||{}),
    evidence.activity?Object.assign({title:activityTitle,detail:activityDetail},evidence.activity)
      :{title:activityTitle,detail:activityDetail,status:reported?reported.status:null,evidence:devReadinessEvidence(reported,readiness)},
  ];
}
function clusterBackupChecks(){ return {id:"cluster-backup",item:"cluster_backup",
  more:"Builds a consistent, checksummed archive from a voter snapshot. The destination controls scheduling directly: empty means no scheduled run. The checks are advisory and never prevent saving or invoking a backup. Restore first onto an isolated instance — a file that has never been restored is not recovery evidence.",
  reqs:[["destination","Existing absolute destination","The daemon must be able to write the configured directory."],
    ["off_node_and_space","Off-node storage and free space","Use a different failure domain and retain at least two image sizes of free space."],
    ["recent_success","Recent successful archive","A nightly backup is healthy when the last verified publish is less than 26 hours old."]]}; }
// One row's requirement lines: the server's row for each listed requirement,
// or the row's own static facts. `status` null means nothing was reported.
function clusterSettingChecks(row,settings,readiness){
  const observed=(row.reqs||[]).map(([reqId,title,detail])=>{
    const found=devReadinessRow(readiness,row.item,reqId);
    return {title,detail,status:found?found.status:null,evidence:devReadinessEvidence(found,readiness)};
  });
  return [...(row.checks?row.checks(settings,readiness):[]),...observed];
}
// The chip and the text it opens. Both are drawn from the row definition, so
// a readiness document arriving later redraws exactly these and never the
// switches beside them.
function clusterChecksChip(row,checks,readiness){
  const chip=(row.chip&&row.chip())||PlurxClusterPanel.clusterReadinessChip(row.checks?{}:readiness,checks);
  return `<span class="clchip${chip.tone?` ${chip.tone}`:""}">${esc(chip.label)}</span>`;
}
function clusterChecksMore(row,checks){
  const mark=status=>status==="met"?`<i class="clgood">✓</i>`:status==="unmet"?`<i class="clwarn">!</i>`:`<i class="muted">·</i>`;
  return `<p>${esc(row.more)}</p>${checks.map(check=>`<div class="clcheck">${mark(check.status)}<div><b>${esc(check.title)}</b>${
    check.evidence?` <span>— ${esc(check.evidence)}</span>`:""}${check.link?` <a href="#/settings/system">Settings › System</a>`:""}${
    check.detail?`<small>${esc(check.detail)}</small>`:""}</div></div>`).join("")}`;
}
function clusterChecksHtml(row,settings,readiness){
  if(!row.more) return {chip:"",more:""};
  const checks=clusterSettingChecks(row,settings,readiness);
  return {
    // A row that lists no requirement has nothing to report about them.
    chip:!row.reqs&&!row.checks?"":`<span class="system-state" data-clchip="${row.id}">${clusterChecksChip(row,checks,readiness)}</span>`,
    more:`<div data-clmore="${row.id}">${clusterChecksMore(row,checks)}</div>`,
  };
}
// One full-width row of the lower cards: a name and what it does, its state and
// controls on the right, and the detail it opens. `signature` names what the
// row is reporting; while it is non-empty the row starts open.
function clusterRowOpen(id,signature){
  const choice=CLUSTER_ROW_OPEN[id];
  return choice&&choice.signature===signature?choice.open:signature!=="";
}
function clusterRow(row){
  const signature=row.signature||"", open=clusterRowOpen(row.id,signature);
  return `<div class="system-capability system-setting${row.child?" child":""}"${row.attrs||""}><div class="system-rowline">
    <button type="button" class="system-rowbtn" data-clrow="${row.id}" data-signature="${esc(signature)}" aria-expanded="${open}" aria-controls="clmore-${row.id}" onclick="toggleClusterRow(this)"><span class="t">${esc(row.title)}</span><span class="system-rowdesc">${esc(row.line||"")}</span></button>
    <div class="system-rowside">${row.side||""}</div></div>
    <div class="system-detail" id="clmore-${row.id}"${open?"":" hidden"}>${row.detail}</div></div>`;
}
function toggleClusterRow(button){
  const more=document.getElementById(button.getAttribute("aria-controls"));
  if(!more) return;
  more.hidden=!more.hidden;
  button.setAttribute("aria-expanded",String(!more.hidden));
  CLUSTER_ROW_OPEN[button.dataset.clrow]={open:!more.hidden,signature:button.dataset.signature||""};
}
// A readiness document arrived (or failed) after the settings were drawn:
// redraw the chips and their text in place. The switches, an unsaved edit and
// an open expansion stay exactly as they are.
function patchClusterReadiness(readiness){
  const settings=SETTINGS_DATA&&SETTINGS_DATA.settings;
  if(!settings) return;
  for(const row of [...clusterSettingRows(),clusterBackupChecks()]){
    if(!row.more) continue;
    const checks=clusterSettingChecks(row,settings,readiness);
    const chip=document.querySelector(`[data-clchip="${row.id}"]`);
    if(chip) chip.innerHTML=clusterChecksChip(row,checks,readiness);
    const more=document.querySelector(`[data-clmore="${row.id}"]`);
    if(more) more.innerHTML=clusterChecksMore(row,checks);
    const verdict=row.id==="cluster-backup"?document.querySelector("[data-clbackup]"):null;
    if(verdict) verdict.innerHTML=clusterBackupVerdict(settings,checks);
  }
}
function clusterSettingRow(row,settings,readiness){
  const checks=clusterChecksHtml(row,settings,readiness);
  const control=row.always
    ? `<span class="clauto">always on</span>`
    : `<input type="checkbox" id="${row.id}"${(row.defaultOn?settings[row.key]!==false:!!settings[row.key])?" checked":""} aria-label="${esc(row.title)}">`;
  // A narrow screen drops the line beside the name, so the detail repeats it.
  return clusterRow({id:row.id,title:row.title,line:row.line,child:row.child,side:checks.chip+control,
    detail:`<p${checks.more?' class="system-rowdesc-inner"':""}>${esc(row.line)}</p>${checks.more}`});
}
// The mount and its three states. A repaint keeps the live node (see
// SETTINGS_KEPT_MOUNTS), so an unsaved switch, the Save it enabled and an
// open expansion survive every status repaint and a Refresh.
function clusterSettingsSection(d){
  const settings=d&&d.settings;
  const head=`<div class="system-heading"><h2 id="cluster-settings-title">Cluster settings</h2></div>`;
  if(!settings) return `<section class="card system-card" id="cluster-settings" data-state="loading" aria-labelledby="cluster-settings-title">${head}<div class="empty">Loading cluster settings…</div></section>`;
  // A failed readiness read is not cached as data, so fall back to the last
  // document the page received (which records the failure) rather than draw
  // every chip as "checking…" forever.
  const readiness=d.developerReadiness||DEVELOPER_READINESS;
  return `<section class="card system-card setcard" id="cluster-settings" data-state="ready" aria-labelledby="cluster-settings-title" oninput="markSetCard(this)" onchange="markSetCard(this)">${head}
    <div class="system-resource-rows">${clusterSettingRowsShown(d).map(row=>clusterSettingRow(row,settings,readiness)).join("")}</div>
    <div class="err" id="cluster-settings-error" role="alert"></div>${setCardFoot("saveClusterSettings")}</section>`;
}
// One Save, one PUT, every key on the list this server draws.
async function saveClusterSettings(btn){
  const err=document.getElementById("cluster-settings-error"); if(err) err.textContent="";
  const saving=document.getElementById("cluster-settings"), revision=saving?saving.dataset.revision:undefined;
  btn.disabled=true;
  try{
    /** @type {Record<string,boolean>} */
    const body={};
    for(const row of clusterSettingRowsShown(SETTINGS_DATA)){
      if(!row.key) continue;
      body[row.key]=/** @type {HTMLInputElement} */(document.getElementById(row.id)).checked;
    }
    const saved=cacheSettings(await api("/settings",{method:"PUT",body}));
    toast("Cluster settings saved");
    refreshPublicUrlState(saved);
    const card=document.getElementById("cluster-settings");
    // A switch changed while this save was in flight is not in it.
    if(card&&card.dataset.revision!==revision){ btn.disabled=false; return; }
    if(card) card.outerHTML=clusterSettingsSection({...SETTINGS_DATA,settings:saved,developerReadiness:DEVELOPER_READINESS});
  }catch(error){ if(err) err.textContent=error.message; btn.disabled=false; }
}
// Whether the saved address redirects now, and what holds it back.
function publicUrlState(settings){
  if(!settings.cluster_public_url) return {tone:"muted",label:"None",note:""};
  return settings.cluster_present_nodes
    ?{tone:"system-warn",label:"Not redirecting",note:"The web app is not redirecting to this address, because Show individual nodes is on. Turn it off in Cluster settings to redirect."}
    :{tone:"system-good",label:"Set",note:""};
}
// The web app's one address. It works on a server outside a cluster too, so
// clusterPanel draws this card there as well.
function publicUrlCard(settings){
  const title=`<h2 id="public-url-title">Public address</h2>`;
  if(!settings) return `<section class="card system-card" id="public-url-card" data-state="loading" aria-labelledby="public-url-title"><div class="system-heading">${title}</div><div class="empty">Loading…</div></section>`;
  const url=settings.cluster_public_url||"", state=publicUrlState(settings);
  return `<section class="card system-card setcard" id="public-url-card" data-state="ready" aria-labelledby="public-url-title" oninput="markSetCard(this)" onchange="markSetCard(this)"><div class="system-heading">${title}<span class="system-small ${state.tone}" id="public-url-state">${state.label}</span></div>
    <div class="system-preference system-backup-fields"><label>The one address people use for the web app<input id="public-url" type="url" value="${esc(url)}" placeholder="https://cinema.example"></label></div>
    <div class="hint" id="public-url-note">${esc(state.note)}</div>
    <div class="hint" id="public-url-check" role="status">${esc(publicUrlCheckText(settings))}</div>
    <div class="err" id="public-url-error" role="alert"></div>${setCardFoot("savePublicUrl")}
    <div class="system-resource-rows">${clusterRow({id:"public-url-details",title:"Details",detail:`<p>While this is set and Show individual nodes is off, opening the web app at any other host name goes to this address. Apps, playback and the API keep using node addresses. This does not create the address: a DNS name, a proxy or a shared IP must already lead to a node, and a proxy must pass the original Host header. Leave it empty for no public address. If it stops working, run "plurxd cluster clear-public-url" on any node.</p>`})}</div></section>`;
}
// The check's answer depends on the address and on whether it redirects, so
// its advice is shown only beside the settings it was asked about.
function publicUrlCheckKey(settings){ return JSON.stringify([settings.cluster_public_url||"",!!settings.cluster_present_nodes]); }
function publicUrlCheckText(settings){
  return PUBLIC_URL_CHECK&&PUBLIC_URL_CHECK.key===publicUrlCheckKey(settings)?PUBLIC_URL_CHECK.text:"";
}
// Redraws what the card reports and leaves its field alone, so an unsaved
// address survives. An address already checked on this page is checked again.
function refreshPublicUrlState(settings){
  if(!settings) return;
  const state=publicUrlState(settings);
  const label=document.getElementById("public-url-state"); if(label){ label.textContent=state.label; label.className=`system-small ${state.tone}`; }
  const note=document.getElementById("public-url-note"); if(note) note.textContent=state.note;
  const status=document.getElementById("public-url-check"); if(status) status.textContent=publicUrlCheckText(settings);
  if(PUBLIC_URL_CHECK) void checkPublicUrl(settings);
}
async function checkPublicUrl(settings){
  const key=publicUrlCheckKey(settings);
  let text="";
  if(settings.cluster_public_url){
    try{ text=publicUrlAdvice(await api("/settings/public-url")); }
    catch(error){ text=`Saved, but the address could not be checked: ${error.message}`; }
  }
  // The settings changed while this was out: a later check answers for them.
  if(SETTINGS_DATA.settings&&publicUrlCheckKey(SETTINGS_DATA.settings)!==key) return;
  PUBLIC_URL_CHECK=settings.cluster_public_url?{key,text}:null;
  const status=document.getElementById("public-url-check"); if(status) status.textContent=text;
}
// Advice only. The address is already stored whatever this says.
function publicUrlAdvice(check){
  if(!check||!check.url) return "";
  if(check.answer==="this_server") return `${check.url} answers as this server.`;
  if(check.answer==="redirect_loop") return `Saved, but ${check.url} keeps redirecting to itself, so the web app will not open there. The proxy is not passing the original Host header.`;
  return check.answer==="another_server"
    ?`Saved, but ${check.url} is not answering as this server.`
    :`Saved, but this node got no answer from ${check.url}. Check that browsers can open it.`;
}
async function savePublicUrl(btn){
  const err=document.getElementById("public-url-error"); if(err)err.textContent="";
  const saving=document.getElementById("public-url-card"), revision=saving?saving.dataset.revision:undefined;
  let saved;
  if(btn)btn.disabled=true;
  try{
    saved=await api("/settings",{method:"PUT",body:{cluster_public_url:(/** @type {HTMLInputElement} */ (document.getElementById("public-url"))).value.trim()}});
    cacheSettings(saved);
    toast("Public address saved");
    const card=document.getElementById("public-url-card");
    // Something typed while this save was in flight is not in it: keep the
    // card, its value and its Save.
    if(card&&card.dataset.revision!==revision){ if(btn)btn.disabled=false; }
    else if(card) card.outerHTML=publicUrlCard(saved);
  }catch(error){if(err)err.textContent=error.message;if(btn)btn.disabled=false;return;}
  await checkPublicUrl(saved);
}
// The card's own verdict: whether a run is scheduled, and whether a reported
// check needs reading. When the last archive was published is the check's
// evidence, not a field this page has.
function clusterBackupVerdict(settings,checks){
  const unmet=checks.some(check=>check.status==="unmet");
  return `<span class="${unmet?"system-warn":"system-good"}">Scheduled · ${unmet?"a check needs attention":`daily at ${esc(settings.backup_schedule_utc||"02:30")} UTC`}</span>`;
}
function clusterBackupCard(settings,readiness){
  const title=`<h2 id="cluster-backup-title">Backup</h2>`;
  if(!settings) return `<section class="card system-card" id="cluster-backup" data-state="loading" aria-labelledby="cluster-backup-title"><div class="system-heading">${title}</div><div class="empty">Loading…</div></section>`;
  const enabled=!!String(settings.backup_destination||"").trim();
  const row=clusterBackupChecks(), checks=clusterChecksHtml(row,settings,readiness);
  const setup=enabled||clusterRowOpen("cluster-backup-setup","");
  const head=enabled
    ? `<div class="system-heading">${title}<span class="system-small" data-clbackup>${clusterBackupVerdict(settings,clusterSettingChecks(row,settings,readiness))}</span></div>`
    : `<div class="system-flatrow">${title}<span class="system-small muted">Not scheduled</span><button type="button" class="system-linkbtn" id="cluster-backup-setup"${setup?" hidden":""} onclick="showClusterBackupSetup(this)">Set up</button></div>`;
  return `<section class="card system-card setcard${enabled?"":" system-compact"}" id="cluster-backup" data-state="ready" aria-labelledby="cluster-backup-title" oninput="markSetCard(this)" onchange="markSetCard(this)">${head}
    <div id="cluster-backup-body"${setup?"":" hidden"}><div class="system-preference system-backup-fields"><label>Destination folder on the server<input id="backup-destination" value="${esc(settings.backup_destination||"")}" placeholder="/mnt/nas/plurx-backups"></label>
      <label class="system-field-time">Daily at (UTC)<input id="backup-schedule" value="${esc(settings.backup_schedule_utc||"02:30")}" placeholder="02:30"></label>
      <label class="system-field-narrow">Keep<input id="backup-keep" type="number" min="1" max="365" value="${Number(settings.backup_keep)||14}"></label></div>
    <div class="err" id="backup-settings-error" role="alert"></div>${setCardFoot("saveClusterBackup")}
    <div class="system-resource-rows">${clusterRow({id:row.id,title:"Checks",side:checks.chip,detail:checks.more})}</div></div></section>`;
}
function showClusterBackupSetup(button){
  CLUSTER_ROW_OPEN["cluster-backup-setup"]={open:true,signature:""};
  const body=document.getElementById("cluster-backup-body"); if(body) body.hidden=false;
  button.hidden=true;
  const destination=document.getElementById("backup-destination"); if(destination) destination.focus();
}
async function saveClusterBackup(btn){
  const err=document.getElementById("backup-settings-error"); if(err)err.textContent="";
  const saving=document.getElementById("cluster-backup"), revision=saving?saving.dataset.revision:undefined;
  if(btn)btn.disabled=true;
  try{
    const saved=cacheSettings(await api("/settings",{method:"PUT",body:{
      backup_destination:(/** @type {HTMLInputElement} */ (document.getElementById("backup-destination"))).value,
      backup_schedule_utc:(/** @type {HTMLInputElement} */ (document.getElementById("backup-schedule"))).value,
      backup_keep:Number((/** @type {HTMLInputElement} */ (document.getElementById("backup-keep"))).value)
    }}));
    toast("Cluster backup settings saved");
    const card=document.getElementById("cluster-backup");
    // Something typed while this save was in flight is not in it: keep the
    // card, its value and its Save.
    if(card&&card.dataset.revision!==revision){ if(btn)btn.disabled=false; return; }
    // Redrawn from the answer: a destination just saved (or cleared) changes
    // whether the card is the schedule or one "Not scheduled" line.
    delete CLUSTER_ROW_OPEN["cluster-backup-setup"];
    if(card) card.outerHTML=clusterBackupCard(saved,DEVELOPER_READINESS);
  }catch(error){if(err)err.textContent=error.message;if(btn)btn.disabled=false;}
}
// The settings read failed. Each mount says so with its own retry, so the
// page above never reloads for it; the state marker keeps a repaint from
// drawing "Loading…" over it.
function clusterSettingsUnavailable(message,id="cluster-settings",title="Cluster settings"){
  return `<section class="card system-card" id="${id}" data-state="error"><div class="system-heading"><h2>${title}</h2></div><div class="system-runline"><span class="system-small system-warn" role="alert">${title} are unavailable: ${message}</span><button class="ghost sm" onclick="retryClusterSettings(this)">Retry</button></div></section>`;
}
async function retryClusterSettings(button){
  const generation=PAGE_RENDER_GENERATION;
  if(button) button.disabled=true;
  try{
    await loadSettingsKey("settings",generation);
    if(settingsCurrent(generation,"cluster")) patchSettingsSecondary("cluster","settings",SETTINGS_DATA.settings);
  }catch(error){
    if(error&&error.status===401) throw error;
    if(settingsCurrent(generation,"cluster")) patchSettingsSecondaryError("cluster","settings",error);
  }
}

// ---- cluster features ------------------------------------------------------
// GET /api/v1/cluster/features as a table: one row per cluster feature, one
// column per node, each cell the server's state for that node now and its
// counts since the node started (docs/cluster/CLUSTER-FEATURE-VISIBILITY.md).
// The words and the arithmetic are PlurxClusterPanel's; this draws them and
// keeps which rows are open. The banner has its own mount in the alert slot,
// so the page says it before the tables do.
function clusterFeatureClock(unix){
  if(!unix) return "";
  const at=new Date(Number(unix)*1000);
  const time=at.toLocaleTimeString([],{hour:"2-digit",minute:"2-digit"});
  return at.toDateString()===new Date().toDateString()?time:`${at.toLocaleDateString([],{month:"short",day:"numeric"})} ${time}`;
}
function clusterFeaturesAlert(doc){
  const banner=PlurxClusterPanel.clusterFeatureBanner(doc);
  if(!banner) return `<div id="cluster-features-alert"></div>`;
  const first=PlurxClusterPanel.clusterFeatureDefinition(banner.features[0]).name;
  const blocked=banner.blockedNodes.map(id=>esc(clusterFeatureNodeLabel(doc,id)));
  return `<div id="cluster-features-alert"><div class="clalert bad clfeatbanner" role="status"><div><b>${esc(banner.title)}</b>
    <p>${esc(banner.body)}${banner.cause?` ${esc(banner.cause)}`:""}</p>
    <p><button type="button" class="cllink" id="clfeat-banner-show" onclick='revealClusterFeature(${esc(JSON.stringify(banner.features[0]))})'>Show ${esc(first.toLowerCase())}</button>${
      blocked.length?` · Check <a href="#/settings/system">Settings › System</a> on each of ${blocked.join(", ")}`:""}</p></div></div></div>`;
}
function clusterFeatureNodeLabel(doc,nodeId){
  const node=((doc&&doc.nodes)||[]).find(row=>row.node_id===nodeId);
  return (node&&(node.name||node.node_id))||nodeId;
}
function clusterFeatureDetailHtml(doc,featureId){
  const detail=PlurxClusterPanel.clusterFeatureDetail(doc,featureId);
  if(!detail) return "";
  const bars=detail.reasons.map(r=>`<div class="clfreason"><span>${esc(r.label)}</span><span class="clfbar" aria-hidden="true"><span class="${r.tone}" style="width:${r.share}%"></span></span><span class="num">${esc(r.n.toLocaleString("en-US"))}</span></div>`).join("");
  const recent=detail.recent.length
    ? `<ol class="clfrecent">${detail.recent.map(r=>{
        const at=Number(r.unix)>0?new Date(Number(r.unix)*1000):null;
        return `<li>${at?`<time datetime="${esc(at.toISOString())}">${esc(clusterFeatureClock(r.unix))}</time>`:`<span class="muted">—</span>`}<span>${esc(r.text)}</span></li>`;
      }).join("")}</ol>`
    : `<p class="muted">No refusals since start.</p>`;
  const last=detail.lastSuccess
    ? `Last success: <b>${esc(clusterFeatureClock(detail.lastSuccess.unix))}</b> on ${esc(detail.lastSuccess.node)}.`
    : "No success since start.";
  return `<div class="clfdetail"><div><h3>Outcomes since start, by reason</h3>${bars||`<p class="muted">Nothing counted yet.</p>`}
      <p class="muted">Each node counts the attempts it made; a refusal names the peer it involved.</p></div>
    <div><h3>Recent refusals</h3>${recent}<p>${last}</p></div></div>`;
}
function clusterFeaturesSection(doc){
  const head=small=>`<div class="clcardhead"><h2 id="cluster-features-title">Cluster features${small?`<small>${small}</small>`:""}</h2></div>`;
  if(doc===undefined||doc===null)
    return `<section class="clcard" id="cluster-features" aria-labelledby="cluster-features-title">${head("")}<div class="empty">Loading cluster features…</div></section>`;
  // An older server has no report: say so in one line and draw nothing else.
  if(doc.unsupported)
    return `<div class="clnote" id="cluster-features">Cluster features are not shown: this server does not report them yet. They appear once every node runs a build with the feature report.</div>`;
  if(doc.unavailable)
    return `<section class="clcard" id="cluster-features" aria-labelledby="cluster-features-title">${head("")}<div class="clnote">Cluster features are unavailable: ${esc(doc.message||"request failed")}</div></section>`;
  const nodes=doc.nodes||[];
  const reporting=nodes.filter(n=>n.reachable!==false).length;
  const observed=doc.generated_unix?`<span id="clfeat-observed">Observed ${esc(fmtAgo(doc.generated_unix))}</span> · `:"";
  const rows=PlurxClusterPanel.clusterFeatureRows(doc);
  const columns=2+nodes.length;
  const body=rows.map(row=>{
    const open=CLUSTER_OPEN_FEATURES.indexOf(row.id)!==-1;
    const id=esc(row.id);
    return `<tr class="clfeatrow${row.bad?" bad":""}${open?" setopen":""}" id="clfeat-${id}">
      <th scope="row"><button type="button" class="clfeatbtn" id="clfeatbtn-${id}" data-feature="${id}" aria-expanded="${open}" aria-controls="clfeatdetail-${id}" onclick="toggleClusterFeature(this)"><span class="clchev" aria-hidden="true">${open?"▾":"▸"}</span><span><span class="t">${esc(row.name)}</span>${row.what?`<span class="d">${esc(row.what)}</span>`:""}</span></button></th>
      <td data-label="Setting" class="muted">${esc(row.setting)}</td>
      ${row.cells.map((cell,index)=>`<td data-label="${esc(clusterFeatureNodeLabel(doc,nodes[index].node_id))}"><span class="clfpill ${cell.tone}">${esc(cell.label)}</span><span class="clfcount">${esc(cell.counts)}</span></td>`).join("")}</tr>
    <tr class="clfeatdetail" id="clfeatdetail-${id}"${open?"":" hidden"}><td colspan="${columns}">${open?clusterFeatureDetailHtml(doc,row.id):""}</td></tr>`;
  }).join("");
  return `<section class="clcard" id="cluster-features" aria-labelledby="cluster-features-title">${head(`${observed}${reporting} of ${nodes.length} node${nodes.length===1?"":"s"} reporting`)}
    <p class="clfeatintro">Every feature that uses more than one node. Each cell is that node’s state now and its outcomes since the node started. Select a feature for reasons and recent refusals.</p>
    <div class="clfeatscroll"><table class="clfeattable"><thead><tr><th scope="col">Feature</th><th scope="col">Setting</th>${
      nodes.map(n=>`<th scope="col">${esc(n.name||n.node_id)}</th>`).join("")}</tr></thead><tbody>${body}</tbody></table></div>
    <p class="clfeatlegend"><span class="clfpill bad">Red</span> on, refusals and no successes in ${esc(PlurxClusterPanel.clusterFeatureWindowText(doc.window_seconds))}. <span class="clfpill warn">Amber</span> some refusals, or falling back. <span class="clfpill idle">Idle</span> on and ready, not used since start. <span class="clfpill off">Not reporting</span> the node did not answer. <span class="clfpill off">Not used</span> the feature does not apply on that node.</p></section>`;
}
// Opening a row is state, not a repaint: the detail is drawn in place from the
// document already held, and the next repaint draws it open again.
function toggleClusterFeature(button){
  const id=button&&button.getAttribute("data-feature");
  if(!id) return;
  const open=CLUSTER_OPEN_FEATURES.indexOf(id)===-1;
  CLUSTER_OPEN_FEATURES=open?CLUSTER_OPEN_FEATURES.concat([id]):CLUSTER_OPEN_FEATURES.filter(f=>f!==id);
  const detail=document.getElementById("clfeatdetail-"+id);
  if(detail){
    if(open) detail.firstElementChild.innerHTML=clusterFeatureDetailHtml(PlurxClusterPanel.clusterFeaturesNamed((SETTINGS_DATA||{}).clusterFeatures,(SETTINGS_DATA||{}).cluster),id);
    detail.hidden=!open;
  }
  const row=document.getElementById("clfeat-"+id);
  if(row) row.classList.toggle("setopen",open);
  button.setAttribute("aria-expanded",String(open));
  const chev=button.querySelector(".clchev");
  if(chev) chev.textContent=open?"▾":"▸";
}
// The banner's and the Maintenance card's "show": open the row and bring it
// into view, without a route change that would reload the tab.
function revealClusterFeature(id){
  // A warning that names no feature opens the first refusing row.
  const button=/** @type {HTMLButtonElement|null} */(id?document.querySelector(`.clfeatbtn[data-feature="${CSS.escape(id)}"]`)
    :document.querySelector(".clfeatrow.bad .clfeatbtn"));
  if(button&&button.getAttribute("aria-expanded")!=="true") toggleClusterFeature(button);
  const target=(button&&button.closest("tr"))||document.getElementById("cluster-features");
  if(target&&target.scrollIntoView) target.scrollIntoView({block:"start"});
  if(button) button.focus({preventScroll:true});
}
// A new report: redraw the banner, the section, and the placement row's
// evidence in place. The settings card is a kept mount, so its switches and an
// unsaved edit stay; only its chips and check text are redrawn.
function patchClusterFeatures(){
  const data=SETTINGS_DATA||{};
  // Every control in the redrawn markup has an id, so a keyboard or
  // screen-reader user on a row or the banner keeps their place.
  const active=document.activeElement;
  const focused=active&&active.id&&active.closest&&active.closest("#cluster-features,#cluster-features-alert")?active.id:null;
  const alert=document.getElementById("cluster-features-alert");
  if(alert) alert.outerHTML=clusterFeaturesAlert(PlurxClusterPanel.clusterFeaturesNamed(data.clusterFeatures,data.cluster));
  const section=document.getElementById("cluster-features");
  if(section) section.outerHTML=clusterFeaturesSection(PlurxClusterPanel.clusterFeaturesNamed(data.clusterFeatures,data.cluster));
  if(focused){
    const again=document.getElementById(focused);
    if(again&&again.focus) again.focus({preventScroll:true});
  }
  patchClusterReadiness(data.developerReadiness||DEVELOPER_READINESS);
}
