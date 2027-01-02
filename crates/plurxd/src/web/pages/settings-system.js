"use strict";
function usersPanel(users,settings){
  const admins=users.filter(u=>u.is_admin).length;
  const summary=`${users.length} account${users.length===1?"":"s"} · ${admins} admin${admins===1?"":"s"}`;
  return `${setHead("Users",summary,`<button class="sm" onclick="openUserDrawer('new')">+ Add user</button>`)}
      ${USER_DRAWER==="new"?userDrawerHtml(null):""}
      <div class="card" style="padding:8px 10px 4px"><table><thead><tr><th>User</th><th>Role</th><th>Created</th><th></th></tr></thead>
      <tbody>${users.map(u=>userRow(u)).join("")}</tbody></table></div>${queueUserGrants()}
      ${signInExpiryCard(settings)}`;
}
// Which user row has its drawer open ("new" for the add form, a user id for
// a password reset, or null). Same rules as the library drawer.
let USER_DRAWER=null;
function openUserDrawer(id){
  USER_DRAWER=(USER_DRAWER===id)?null:id;
  renderSettings();
  const first=/** @type {HTMLInputElement} */(document.querySelector(".setdrawer input")); if(first) first.focus();
}
// The add form and the password reset are the same drawer: a password typed
// twice. Reset used to be two prompt() dialogs; a form with a confirm field
// is what the other two password forms already were.
function userDrawerHtml(u){
  const id=u?u.id:"new";
  const fields=`<div class="setfields">
      ${u?"":`<div><label for="un">Username</label><input id="un" placeholder="Username" autocomplete="off" style="min-width:180px"></div>`}
      <div><label for="up-${id}">${u?"New password":"Password"} <span class="muted">(min 8)</span></label><input id="up-${id}" type="password" autocomplete="new-password" style="min-width:200px"></div>
      <div><label for="up2-${id}">Confirm password</label><input id="up2-${id}" type="password" autocomplete="new-password" style="min-width:200px"></div>
      ${u?"":`<div><label>&nbsp;</label><label class="chk" for="ua"><input type="checkbox" id="ua"> Administrator</label></div>`}
      <div class="err" id="uerr"></div>
    </div>`;
  const body=u
    ? `${fields}<div class="hint">Their current sessions are signed out when the password changes.</div>
       <div class="setfoot"><button class="sm" onclick="resetPw(${u.id},${esc(JSON.stringify(u.username))},this)">Set password</button><button class="ghost sm" onclick="openUserDrawer(null)">Cancel</button></div>`
    : `${fields}<div class="setfoot"><button class="sm" onclick="addUser(this)">Add user</button><button class="ghost sm" onclick="openUserDrawer(null)">Cancel</button></div>`;
  return u
    ? `<tr class="setdrawer" id="userdrawer-${id}"><td colspan="4">${body}</td></tr>`
    : `<div class="card setdrawer" id="userdrawer-new" style="margin-bottom:14px"><h2 class="section" style="margin:0 0 6px;padding:0;border:0">Add user</h2>${body}</div>`;
}
function buildTag(sys){
  const b=sys.build;
  if(!b || b==="unknown")
    return ` <span class="muted" style="font-size:12px" title="Built from a context with no .git and no PLURX_BUILD_REF, so the image cannot name its commit — its source date below (the commit time when the build was given one, otherwise the compile time) is the next best thing. Deploy with 'make docker-up', which stamps it.">(unstamped · dated ${esc(sourceDateLabel(sys.built_at))})</span>`;
  if(b==="v"+sys.version || b===sys.version) return "";
  return ` <span class="muted" style="font-size:12px">(${esc(b)})</span>`;
}
// The build's source date (`built_at`: SOURCE_DATE_EPOCH, else the commit
// time, else the compile time; crates/plurxd-version/build_support/source_date.rs),
// shortened for a UI: the date distinguishes one deploy from another, the
// seconds never do.
function sourceDateLabel(s){
  if(!s) return "unknown";
  const m=/^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(s);
  return m? `${m[3]} ${["Jan","Feb","Mar","Apr","May","Jun","Jul","Aug","Sep","Oct","Nov","Dec"][+m[2]-1]} ${m[4]}:${m[5]}Z` : s;
}
// One string that answers "which build am I looking at". Prefers the commit,
// falls back to the build's source date -- because "unknown" cannot answer the
// only question anybody asks this for, and a date can. For an exact-tag
// release that date is the tagged commit's, not when the binary was compiled.
function buildLabel(){
  const s=SERVER||{};
  const v=s.version||"?";
  const b=s.build;
  if(b && b!=="unknown" && b!=="v"+v && b!==v) return `${v} · ${b}`;
  return `${v} · dated ${sourceDateLabel(s.built_at)}`;
}
// What the boot probe found out about tone-mapping HDR on this machine.
//
// Worth a line of its own because falling back to the CPU chain is *silent*:
// everything still plays, 4K just stays slow, and there is nothing on screen to
// distinguish "this box has no GPU tone-map" from "the driver refused the
// graph" — which are the difference between shrugging and installing a package.
// Rejected candidates remain available in a collapsed disclosure, so a working
// GPU selection is not buried under diagnostics from the other probes.
//
// The Metal graph is proved here like any other, but sessions reach it only
// through Mac video processing, so node selection stays on the CPU chain when
// it passes. The HDR line follows that context: green Metal when it is on and
// has observed the graph; otherwise the node's own selection, with a note that
// Metal matched the CPU picture and what it is waiting on.
function toneMapHtml(tm, mac){
  if(!tm) return `<span class="muted">—</span>`;
  const verdicts=tm.verdicts||[];
  const metal=verdicts.find(v=>v.pipeline==="vt_tonemap_metal"&&v.passed);
  const macMetal=mac&&mac.hdr10_metal||{};
  const macReady=!!(metal&&mac&&mac.enabled&&macMetal.availability==="available");
  const gpu=macReady||!!(tm.selected&&tm.selected!=="cpu");
  // Everything the probe rejected. The CPU chain is the reference the others
  // are measured against rather than a candidate, so it never appears as one —
  // "CPU tone-map: 1.0× — not selected" is a line that tells nobody anything.
  // A candidate this FFmpeg build cannot express is a platform fact, listed
  // after the rejections and never counted as a reason for falling back.
  const rejected=verdicts.filter(v=>!v.passed && !v.unavailable && v.pipeline!==tm.selected);
  const unavailable=verdicts.filter(v=>v.unavailable);
  const head = gpu
    ? `<span style="color:var(--good)">${esc(macReady?metal.label:tm.selected_label)}</span>`
    : esc(tm.selected_label||"CPU tone-map");
  if(!tm.ran){
    // Not probed is not the same as everything failing, and the reason says
    // which — usually "software encoder", where a GPU graph would have to
    // download every frame anyway and there is nothing to gain.
    const why=(tm.verdicts||[])[0];
    return `${head} <span class="muted">(${esc(why&&why.rejected||"not probed")})</span>`;
  }
  // A CPU selection after a real probe is a *fallback*, and saying so is the
  // whole point of this line: everything still plays, 4K just stays slow, and
  // without this there is nothing on screen to distinguish a box with no GPU
  // tone-map from one whose driver refused the graph.
  let note="";
  if(metal&&!macReady){
    const speed=Number.isFinite(metal.speedup)?` at ${metal.speedup.toFixed(2)}× the CPU chain`:"";
    const waiting=!(mac&&mac.enabled)
      ? "HDR uses it once Mac video processing is on in Settings → Developer"
      : macMetal.availability==="unavailable"
        ? `Mac video processing reports it unavailable (${esc(macMetal.reason||"unknown")})`
        : "Mac video processing is still checking it";
    note=` <span class="muted">— ${esc(metal.label)} matched the CPU picture${speed}; ${waiting}</span>`;
  } else if(!gpu && rejected.length){
    note=` <span class="muted">— fell back</span>`;
  }
  const rows=rejected.concat(unavailable).map(v=>
    `<div class="muted" style="font-size:12px">${esc(v.label)}: ${esc(v.rejected||"rejected")}</div>`
  ).join("");
  const details=rows
    ? `<details class="muted" style="margin-top:4px;font-size:12px"><summary style="cursor:pointer">Probe details</summary><div style="margin-top:6px;overflow-wrap:anywhere">${rows}</div></details>`
    : "";
  return `${head}${note}${details}${tm.census?censusMount(tm.census):""}`;
}
function censusMount(census){
  return census?`<div id="tone-map-census" style="margin-top:8px">${toneMapCensusHtml(census)}</div>`:"";
}
// The tone-map census (docs/streaming/TONE-MAP-CENSUS.md): every GPU graph
// this node could pair with its encoder, measured against the CPU chain on
// authored PQ signals, with a still of each. GPU work on a production node, so
// it runs only from this button, waits behind and yields to any viewer, says
// which graph it is on, and has a Stop.
//
// Distances are 8-bit levels of 16x9 block means, Y/U/V, and they are
// distance from the CPU chain — a baseline, not a reference picture.
function toneMapCensusHtml(c){
  const active=c.state==="queued"||c.state==="running";
  const ago=c.since?fmtAgo(Math.floor(c.since/1000)):"";
  const words={
    idle:`<span class="muted">Not run on this node.</span>`,
    queued:`Queued <span class="muted">— ${esc(c.step||"waiting for a free hardware slot")}</span>`,
    running:`Running <span class="muted">— ${esc(c.step||"")}</span>`,
    finished:`Finished <span class="muted">${esc(ago)}</span>`,
    yielded:`<span style="color:var(--warn,#fbbf24)">Yielded to playback</span> <span class="muted">${esc(ago)} — run it again when the node is idle</span>`,
    stopped:`Stopped <span class="muted">${esc(ago)}</span>`,
    failed:`<span style="color:var(--bad)">Failed</span> <span class="muted">— ${esc(c.reason||"")}</span>`,
  };
  const control=active
    ? `<button class="ghost sm" onclick="stopToneMapCensus(this)">Stop</button>`
    : `<button class="ghost sm" onclick="startToneMapCensus(this)">Run census</button>`;
  const head=`<div class="row" style="gap:10px;align-items:center"><span>Census: ${words[c.state]||esc(c.state)}</span>${control}</div>`;
  const hint=`<div class="muted" style="font-size:12px">Uses the GPU for a minute or two. Waits for and gives way to any viewer.</div>`;
  return head+hint+(c.result?toneMapCensusResultHtml(c.result):"");
}
function toneMapCensusResultHtml(r){
  const lv=n=>n==null?"—":Number(n).toFixed(1);
  const trio=a=>a?a.map(lv).join(" / "):"—";
  const still=name=>name?`<button class="ghost sm" onclick="showCensusStill(this,${esc(JSON.stringify(name))})">still</button>`:"";
  const rows=[];
  (r.baseline||[]).forEach(b=>rows.push(`<tr><td>CPU chain <span class="muted">(baseline)</span></td><td>${esc(b.signal)}</td><td>noise ${lv(b.noise_floor)}</td><td></td><td>${lv(b.brightest_block_luma)}</td><td>${still(b.still)}</td></tr>`));
  (r.candidates||[]).forEach(c=>(c.signals||[]).forEach(s=>rows.push(`<tr><td>${esc(c.label)}${c.selected?` <span class="muted">(selected)</span>`:""}</td><td>${esc(s.signal)}</td>${
    s.distance
      ? `<td>${trio(s.distance.max)}</td><td>${trio(s.distance.p95)}</td><td>${lv(s.brightest_block_luma)}</td><td>${still(s.still)}</td>`
      : `<td colspan="4" class="muted" style="overflow-wrap:anywhere">${s.started?"ran, not measurable":"did not start"}: ${esc(s.reason||"")}</td>`
  }</tr>`)));
  const floor=r.noise_floor_zero?"The CPU chain reproduced itself exactly (noise floor 0).":"The CPU chain differed from itself between runs; read distances against its noise figure.";
  return `<details class="muted" style="margin-top:4px;font-size:12px"><summary style="cursor:pointer">Census results <span class="muted">(${esc(r.key&&r.key.encoder_family||"")} · ${esc(r.key&&r.key.gpu_device||"")})</span></summary>
    <div style="margin-top:6px;overflow-x:auto"><table><thead><tr><th>Graph</th><th>Signal</th><th>Max Δ Y/U/V</th><th>p95 Δ Y/U/V</th><th>Brightest Y</th><th></th></tr></thead><tbody>${rows.join("")}</tbody></table>
    <div>${floor} Distances are from the CPU chain in 8-bit levels of 16×9 block means.</div><div id="tone-map-census-still"></div></div></details>`;
}
async function startToneMapCensus(btn){
  btn.disabled=true;
  try{ paintToneMapCensus(await api("/system/tone-map/census",{method:"POST"})); }
  catch(e){ toast(e.message); btn.disabled=false; }
}
async function stopToneMapCensus(btn){
  btn.disabled=true;
  try{ paintToneMapCensus(await api("/system/tone-map/census/stop",{method:"POST"})); }
  catch(e){ toast(e.message); btn.disabled=false; }
}
// The row describes the node Settings loaded. A poll or a Stop that a
// balanced ingress answered from another node is not this node's census.
function censusFromThisNode(census){
  const sys=SETTINGS_DATA&&SETTINGS_DATA.sys;
  return !!(census&&sys&&(!census.node_id||census.node_id===sys.node_id));
}
function paintToneMapCensus(census){
  if(!censusFromThisNode(census)){
    const mount=document.getElementById("tone-map-census");
    if(mount&&!mount.querySelector(".census-elsewhere")) mount.insertAdjacentHTML("beforeend",`<div class="muted census-elsewhere" style="font-size:12px">Another node answered; reload Settings to see this node's census.</div>`);
    return;
  }
  if(SETTINGS_DATA&&SETTINGS_DATA.sys&&SETTINGS_DATA.sys.tone_map) SETTINGS_DATA.sys.tone_map.census=census;
  const mount=document.getElementById("tone-map-census");
  if(mount) mount.innerHTML=toneMapCensusHtml(census);
}
function toneMapCensusActive(){
  const c=SETTINGS_DATA&&SETTINGS_DATA.sys&&SETTINGS_DATA.sys.tone_map&&SETTINGS_DATA.sys.tone_map.census;
  return !!c&&(c.state==="queued"||c.state==="running");
}
// A still is an authenticated route, so it is fetched with the session's
// credential and shown from a blob rather than linked.
async function showCensusStill(btn,name){
  const mount=document.getElementById("tone-map-census-still");
  if(!mount) return;
  try{
    const res=await api(`/system/tone-map/census/stills/${encodeURIComponent(name)}`,{raw:true});
    if(!res.ok) throw new Error(`still unavailable (${res.status})`);
    const url=URL.createObjectURL(await res.blob());
    // One still is shown at a time; release the one it replaces.
    if(mount.dataset.stillUrl) URL.revokeObjectURL(mount.dataset.stillUrl);
    mount.dataset.stillUrl=url;
    mount.innerHTML=`<div style="margin-top:6px">${esc(name)}</div><img alt="${esc(name)}" style="max-width:100%;margin-top:4px" src="${url}">`;
  }catch(e){ toast(e.message); }
}
// What each library's storage reads at, in the unit the rest of the page uses
// for bitrates — so "this mount does 240 Mb/s" and "this file is 69 Mb/s" can
// be compared by looking at them.
//
// The input side of the pipeline, and the last part of it with no number. A
// source the server cannot read fast enough never says so: it surfaces as a
// client stall, which reads as a network or encoder problem and sends people
// to tune the two halves that were working.
// Storage is one flat line whenever the whole answer fits on it: not
// measured, no locations, or one location with a plain read rate. It expands,
// as a table in the Playback performance style, only when there are several
// locations or a measurement has something to add (a note, a seek time, a
// temporary test file, a suspected cache read).
function systemStorageCard(sys){
  const st=sys.storage||{}, mounts=st.mounts||[];
  const mbit=mount=>(mount.read_bps/1e6).toFixed(0), mbyte=mount=>(mount.read_bps/8e6).toFixed(0);
  const when=st.measured_at?`measured ${esc(fmtAgo(st.measured_at))}`:"";
  // Nothing measures storage at start: the measurement reads media from every
  // library location, so it runs only when an admin asks for it.
  const action=label=>`<button class="system-linkbtn" onclick="remeasureStorage(this)">${label}</button>`;
  const flat=(text,label)=>`<section class="card system-card system-compact" id="system-storage-card"><div class="system-flatrow"><span>Storage</span><span class="system-small muted">${text}</span>${action(label)}</div></section>`;
  if(!st.ran)return flat("Not measured since this server started","Measure");
  if(!mounts.length)return flat("No library locations to measure","Measure");
  const plain=mount=>mount.read_bps!=null&&!mount.note&&!mount.cache_suspect&&mount.seek_ms==null&&!mount.temporary_file;
  // The read rate IS the ceiling a source bitrate is compared against.
  if(mounts.length===1&&plain(mounts[0]))return flat(`${esc((mounts[0].roots||[]).join(", "))} <span class="system-value">${mbit(mounts[0])} Mb/s</span>${when?` · ${when}`:""}`,"Measure again");
  const missing=mounts.filter(mount=>mount.read_bps==null).length, suspect=mounts.some(mount=>mount.cache_suspect||(mount.read_bps!=null&&mount.note));
  const measured=mounts.filter(mount=>mount.read_bps!=null);
  const slowest=measured.length?Math.min(...measured.map(mount=>mount.read_bps)):null;
  const summary=missing?`${missing} of ${mounts.length} not measured`:suspect?"A measurement needs attention":mounts.length===1?`${(slowest/1e6).toFixed(0)} Mb/s`:`${mounts.length} locations · slowest ${(slowest/1e6).toFixed(0)} Mb/s`;
  const seek=mounts.some(mount=>mount.seek_ms!=null);
  // No library file was big enough, so the probe wrote, read and removed a
  // temporary one. Said so, because the number is from that file.
  const note=mount=>mount.read_bps==null?`<div class="system-small system-bad">${esc(mount.note||"Not measured")}</div>`
    :mount.note||mount.cache_suspect?`<div class="system-small system-warn">${esc(mount.note||"May reflect cached data")}</div>`
    :mount.temporary_file?'<div class="system-small muted">Measured with a temporary test file</div>':"";
  // MB/s beside Mb/s because the two get confused constantly and every other
  // tool an operator reaches for (dd, iostat) reports bytes.
  const rows=mounts.map(mount=>`<tr><td>${esc((mount.roots||[]).join(", "))}${note(mount)}</td><td>${mount.read_bps==null?"—":mbit(mount)}</td><td>${mount.read_bps==null?"—":mbyte(mount)}</td>${seek?`<td>${mount.seek_ms==null?"—":mount.seek_ms.toFixed(1)}</td>`:""}</tr>`).join("");
  return `<section class="card system-card system-compact system-performance" id="system-storage-card"><details id="system-storage"><summary><span>Storage</span><span class="system-small ${missing||suspect?"system-warn":"muted"}">${esc(summary)}</span></summary><div class="system-storage-body"><div class="system-comparison-scroll"><table aria-label="Read rate per library location"><thead><tr><th>Library location</th><th>Read (Mb/s)</th><th>(MB/s)</th>${seek?"<th>Seek (ms)</th>":""}</tr></thead><tbody>${rows}</tbody></table></div><div class="system-runline"><span class="system-small muted">A remux or direct play needs its own bitrate sustained from its location${when?` · ${when}`:""}</span><button onclick="remeasureStorage(this)">Measure again</button></div></div></details></section>`;
}
// Synchronous by design: the button asked for a measurement, and it may take
// as long as a sleeping array takes to answer. Re-rendering immediately with
// the previous numbers would look like it worked and be wrong.
async function remeasureStorage(btn){
  const was=btn.textContent, node_id=SETTINGS_DATA?.sys?.node_id; btn.disabled=true; btn.textContent="Measuring…";
  try{
    const st=await api("/system/storage",{method:"POST"});
    if(node_id&&SETTINGS_DATA?.sys?.node_id===node_id){
      SETTINGS_DATA.sys.storage=st;
      replaceSystemCard("system-storage-card",systemStorageCard(SETTINGS_DATA.sys));
      // A measurement asked for from the one-line card opens the table it produced.
      const table=document.getElementById("system-storage");
      if(table&&btn.closest&&!btn.closest("details"))table.setAttribute("open","");
    }
  }catch(e){ toast(e.message); btn.disabled=false; btn.textContent=was; }
}
function playbackSummaryCard(events){
  const rows=Array.isArray(events)?events:[];
  const starts={};
  rows.filter(e=>e.event==="ttff"&&Number.isFinite(e.ms)).forEach(e=>
    (starts[e.method||"unknown"]||(starts[e.method||"unknown"]=[])).push(Number(e.ms)));
  const pct=(a,p)=>{ const s=a.slice().sort((x,y)=>x-y); return s.length?s[Math.min(s.length-1,Math.floor((s.length-1)*p))]:null; };
  const ttff=Object.entries(starts).sort().map(([method,values])=>
    `<span class="stgpath">${esc(method)}</span><span>p50 ${pct(values,.5)} ms · p95 ${pct(values,.95)} ms <span class="muted">(${values.length})</span></span>`).join("");
  const stalls={supply:0,decode:0,other:0};
  rows.filter(e=>e.event==="stall").forEach(e=>{ const d=e.detail||""; stalls[d.includes("supply")?"supply":d.includes("decode")?"decode":"other"]++; });
  const suspended=rows.filter(e=>e.event==="resume"&&Number.isFinite(e.ms)).reduce((n,e)=>n+e.ms,0)/1000;
  return `<div class="card"><h2 class="section" style="margin-top:0">Playback <span class="muted">(7 days)</span></h2>
    ${ttff?`<div class="stgtable">${ttff}</div>`:`<span class="muted">No time-to-first-frame rows yet.</span>`}
    <div class="hint">Stalls: ${stalls.supply} supply · ${stalls.decode} decode · ${stalls.other} other<br>
      Encoder suspended: ${suspended.toFixed(1)} seconds · ${rows.length} stored event${rows.length===1?'':'s'} shown</div></div>`;
}
// A segment request that arrives before its media exists waits rather than
// failing, under a per-viewer cap and a node-wide one. When either refuses, the
// player gets a 503 — and this row is the only place on the node that says how
// many are parked, what ceiling they are against, and which cap turned anything
// away.
//
// The two refusal classes are named apart on purpose, because they argue for
// opposite actions. Refusals against one viewer's cap are that cap doing its
// job on a client asking for too much at once; raising the node setting fixes
// nothing. Refusals against the node cap are the ones that say the ceiling is
// sized for a smaller machine, so this is the one that points at the setting,
// and it says so.
function blockedGetsHtml(b){
  if(!b) return `<span class="muted">not reported by this server</span>`;
  const waiting=Number(b.waiting)||0, cap=Number(b.cap)||0;
  const viewer=Number(b.refused_session_busy)||0, node=Number(b.refused_pool_full)||0;
  const head=`${waiting} of ${cap} waiting`;
  if(!viewer&&!node) return `${head} <span class="muted">· none refused since start-up</span>`;
  const parts=[];
  if(viewer) parts.push(`${viewer} refused for a single player's limit`);
  if(node) parts.push(`<span style="color:var(--bad)">${node} refused because this server was full</span>`);
  const advice=node?`<div class="muted" style="margin-top:2px">Raising “Waiting segment requests” under Streaming is what changes the second number. The first one it will not change.</div>`:"";
  return `${head} <span class="muted">· since start-up:</span> ${parts.join(" · ")}${advice}`;
}
function ffmpegSupportWarning(sys){
  const support=sys.ffmpeg_support;
  if(!support)return "";
  const missing=(support.rows||[]).filter(row=>row.required&&!row.included), failed=(support.rows||[]).filter(row=>row.required&&row.included&&["failed","unavailable"].includes(row.runtime)), problems=support.package_problems||[];
  if(!missing.length&&!problems.length&&!failed.length)return "";
  const title=missing.length?"FFmpeg lacks required support":problems.length?"FFmpeg package is not verified":"Required media hardware check failed";
  const message=missing.length?`Missing ${missing.map(row=>row.label).join(", ")}.`:problems.length?"Install the required Jellyfin FFmpeg package and restart Cinema.":`Execution failed for ${failed.map(row=>row.label).join(", ")}.`;
  return `<section class="system-notice" role="alert"><strong>${esc(title)}</strong><p>${esc(message)}</p><details><summary>Package and probe details</summary><div class="system-detail">${problems.length?`<p>${esc(problems.join(" · "))}</p>`:""}<p>Using <code>${esc(support.executable)}</code></p><p>${missing.length?"Install the complete Jellyfin FFmpeg package and restart Cinema.":failed.length?"Check the failed probe and GPU driver or device access, then restart Cinema.":""}</p></div></details></section>`;
}
function ffmpegSupportCard(sys){
  const support=sys.ffmpeg_support;
  if(!support)return "";
  const states={passed:"Passed",failed:"Failed",blocked:"Blocked",unavailable:"Unavailable",not_tested:"Not tested",not_applicable:"Not applicable"};
  const rows=support.rows||[], active=rows.filter(row=>row.applicable), others=rows.filter(row=>!row.applicable);
  const render=row=>`<tr><th scope="row">${esc(row.label)}${row.missing?.length&&row.applicable?`<small>${esc(row.missing.join(" · "))}</small>`:""}</th><td>${esc(row.required_for)}${row.required?"":" · optional"}</td><td class="${row.included?'media-support-good':row.required?'media-support-bad':''}">${row.included?"✓ Included":"✕ Missing"}</td><td class="${row.runtime==='passed'?'media-support-good':row.runtime==='failed'?'media-support-bad':''}">${esc(states[row.runtime]||"Not tested")}${row.runtime_detail?`<small>${esc(row.runtime_detail)}</small>`:""}</td></tr>`;
  return `<section class="card media-support" id="ffmpeg-support-card"><div class="media-support-heading"><h2 class="section">Media runtime</h2><span class="${support.package_verified?'media-support-good':'muted'}">${support.package_verified?"✓ Required build verified":"Package identity not verified"}</span></div>
    <dl class="kvgrid"><dt>Using</dt><dd><code>${esc(support.executable)}</code></dd>${support.expected_executable?`<dt>Expected</dt><dd><code>${esc(support.expected_executable)}</code></dd>`:""}</dl>
    <h3>Support for this node</h3><p class="muted">Requirements follow this node’s hardware. Build support and execution results are separate.</p>
    <div class="media-support-table"><table><thead><tr><th scope="col">Capability</th><th scope="col">Required for</th><th scope="col">In build</th><th scope="col">Execution probe</th></tr></thead><tbody>${active.map(render).join("")}</tbody></table></div>
    <p class="muted">Included means the required feature and options exist. Passed means its named test completed. Not tested is not a pass. Real-source playback and picture quality qualification remain separate.</p>
    ${others.length?`<details><summary>Other hardware · not required on this node</summary><ul>${others.map(row=>`<li>${esc(row.label)} — not required</li>`).join("")}</ul></details>`:""}
    <p class="muted">Checked ${esc(new Date(support.checked_at*1000).toLocaleString())}. Checks run at startup; reading this page does not launch new tests.</p></section>`;
}
// System presents configured capabilities. A playback session may choose a
// different path for its codec; live activity belongs on the Activity page.
function systemCapabilityHtml(fact,extra=""){
  const enabled=fact.enabled===true;
  const detail=String(fact.detail||"").split("\n").map(esc).join("<br>");
  return `<details class="system-capability" data-capability="${esc(fact.id)}"><summary><span>${esc(fact.label)}</span><span class="system-state ${enabled?'system-good':'muted'}">${enabled?"Enabled":"Disabled"}</span></summary><div class="system-detail">${detail}${extra}</div></details>`;
}
function systemVersionsCard(sys){
  const support=sys.ffmpeg_support||{}, version=support.executable_version||sys.ffmpeg_version||"Not found";
  const required=support.required_package, expected=support.expected_version;
  const verified=support.package_verified===true;
  const identity=verified?"✓ Required build verified":support.package_verification==="unsupported_platform"?"Package identity not verified on this platform":"Package identity not verified";
  const kv=(label,value)=>value?`<span>${esc(label)}</span><code>${esc(value)}</code>`:"";
  return `<section class="card system-card" id="system-versions"><h2>Versions</h2>
    <div class="system-version"><div class="system-versionline"><strong>Cinema</strong><span>${esc(sys.version||"Unknown")}</span><span class="system-state muted">Running</span></div>
      <details class="system-package"><summary>Build &amp; location</summary><div class="system-detail system-kv">${kv("Build",sys.build&&sys.build!=="unknown"?sys.build:`Unstamped · ${sourceDateLabel(sys.built_at)}`)}${kv("Executable",sys.application_executable)}${kv("Runtime directory",sys.runtime_location)}${kv("Data directory",sys.data_dir)}</div></details></div>
    <div class="system-version"><div class="system-versionline"><strong>Jellyfin FFmpeg</strong><span>${esc(version)}</span><span class="system-state ${verified?'system-good':'muted'}">${esc(identity)}</span></div>
      <details class="system-package"><summary>Required package &amp; location</summary><div class="system-detail"><div class="system-kv">${kv("Required package",required?`Jellyfin FFmpeg ${required}`:null)}${kv("Expected FFmpeg version",expected)}${kv("Required source revision",support.source_revision)}${kv("Executable",support.executable||sys.ffmpeg)}${support.expected_executable?kv("Expected executable",support.expected_executable):""}<span>Integrity checks</span><span>${verified?"Pinned source, Cinema patches and companion files verified":esc((support.package_problems||[]).join(" · ")||"Package identity has not been verified.")}</span></div><details class="system-probes"><summary>Build support &amp; execution checks</summary>${ffmpegSupportCard(sys)}</details></div></details></div>
    </section>`;
}
function systemGraphicsHtml(sys){
  const devices=sys.graphics_devices||[];
  if(!devices.length)return "";
  const vendors=Array.from(new Set(devices.map(device=>device.vendor).filter(Boolean))).join(" + ");
  const rows=devices.map(device=>`<span>${esc(device.vendor||"Graphics device")}</span><span>${esc(device.model||device.device_id||device.id)}${device.render_node?` · <code>${esc(device.render_node)}</code>`:""}</span>`).join("");
  const bindings=(sys.encoder_device_bindings||[]).map(binding=>`<p>${esc(binding.detail||binding.backend)}</p>`).join("");
  return `<details class="system-capability"><summary><span>Graphics devices</span><span class="system-state muted">${esc(vendors||`${devices.length} detected`)}</span></summary><div class="system-detail"><div class="system-kv">${rows}</div>${bindings}</div></details>`;
}
function transcoderCard(sys){
  if(!sys.node_id)return "";
  const enc=sys.encoders||{}, active=sys.hwaccel_pref||"auto", requested=sys.hwaccel_requested||active;
  const names={nvenc:"NVIDIA · NVENC",qsv:"Intel · Quick Sync",vaapi:"VA-API",videotoolbox:"Apple VideoToolbox",software:"CPU (software)"};
  const choices=[["auto",sys.encoder_selected?`Auto (${sys.encoder_selected})`:"Auto"]];
  for(const [value,label] of Object.entries(names))if(value==="software"||enc[value])choices.push([value,label]);
  const available=choices.some(([value])=>value===requested);
  const pending=sys.hwaccel_restart_required||requested!==active||sys.transcoder_optimization?.restart_required;
  const labels={hardware_decoding:"Hardware decoding",hardware_encoding:"Hardware encoding",tone_mapping:"HDR → SDR tone mapping",hardware_scaling:"Hardware scaling",subtitle_burn_in:"Subtitle burn-in",deinterlacing:"Deinterlacing"};
  const facts=sys.transcoding_facts||[];
  const rows=Object.entries(labels).map(([id,label])=>{
    const fact=facts.find(row=>row.id===id)||{id,label,enabled:false,detail:"Capability information has not been reported by this server."};
    const extra=id==="tone_mapping"?systemToneMapDetails(sys.tone_map):"";
    return systemCapabilityHtml(fact,extra);
  }).join("");
  return `<section class="card system-card" id="transcoder-card"><h2>Transcoding</h2>
    <div class="system-preference"><label for="node-hwaccel">Encoding preference<select id="node-hwaccel" data-node-id="${esc(sys.node_id)}" onchange="nodeHwaccelChanged()">${choices.map(([value,label])=>`<option value="${value}"${value===(available?requested:"auto")?" selected":""}>${esc(label)}</option>`).join("")}</select></label><button onclick="saveNodeHwaccel(this)">Save</button></div>
    <p class="system-pref-status muted" id="node-hwaccel-status" aria-live="polite">${!available?"The saved backend is unavailable. Choose and save an available option. ":""}${pending?"Saved choice is waiting for this node to restart.":"Changes take effect after restarting Cinema."}</p>
    ${systemGraphicsHtml(sys)}${rows}</section>`;
}
// Resources: what this node may promise to playback and jobs, the two limits
// an admin sets for it, and what it is holding. One card with three sources:
// /system (capacity and ownership), /settings (the limits) and
// /cluster/features (the cluster's verdict on this node). Each source repaints
// only its own part, so a poll or the cluster's answer never redraws the
// limits an admin may be editing, and saving the limits never redraws the
// verdict.
//
// Admission: the six ceilings this node's ledger admits against
// (resource_ownership.accounting.capacity) and where each came from
// (resource_limits). An Unknown dimension refuses every admission that asks
// for more than zero of it (capacity.rs `check`), so the warning lists only
// the paths whose demand includes that dimension: direct play and
// shared-library direct play reserve memory and handles only.
const ADMISSION_PATHS=["direct play","shared-library direct play","software VOD","adaptive streams","work from other nodes","native packaging"];
const ADMISSION_PRODUCER_PATHS=ADMISSION_PATHS.slice(2);
const ADMISSION_BLOCKS={cpu:ADMISSION_PRODUCER_PATHS,memory:ADMISSION_PATHS,handles:ADMISSION_PATHS,processes:ADMISSION_PRODUCER_PATHS,kernel_tasks:ADMISSION_PRODUCER_PATHS,scratch:["work needing scratch space"]};
const ADMISSION_LABELS={cpu:"CPU",memory:"memory",handles:"file handles",processes:"processes",kernel_tasks:"kernel tasks",scratch:"scratch storage"};
const ADMISSION_UNKNOWN_WHY={unsupported:"not measured on this platform",inaccessible:"could not be read",insufficient_evidence:"not yet measured",first_sample:"first sample pending",stale:"sample is stale",unbounded:"no bound could be read",incomplete_tree:"cgroup view changed while sampling",invalid_counter:"counter was invalid",identity_changed:"process identity changed",unbound_identity:"process identity not bound",counter_regressed:"counter went backwards"};
// What a measured dimension is spent on: every path reserves memory and
// handles, producers also reserve CPU, processes and kernel tasks.
const ADMISSION_USED_BY={cpu:"Transcodes, adaptive streams, packaging and work from other nodes",memory:"Every playback path, including direct play",handles:"Every playback path, including direct play",processes:"Transcodes, adaptive streams, packaging and work from other nodes",kernel_tasks:"Transcodes, adaptive streams, packaging and work from other nodes",scratch:"Work that needs scratch space"};
// One read of the cluster features endpoint per page render generation; the
// result is kept so a repaint in the same generation draws it again.
let ADMISSION_CLUSTER={generation:null,view:null};
function admissionKnown(metric){
  const value=metric&&metric.state==="known"?Number(metric.value):NaN;
  return Number.isFinite(value)&&value>=0?value:null;
}
function admissionCount(value){return Math.round(value).toLocaleString("en-US");}
function admissionBytes(value){
  const gib=value/1073741824;
  if(gib>=1)return `${gib>=100?Math.round(gib):gib.toFixed(1)} GiB`;
  if(value>=1048576)return `${Math.round(value/1048576).toLocaleString("en-US")} MiB`;
  if(value>=1024)return `${Math.round(value/1024).toLocaleString("en-US")} KiB`;
  return `${value} B`;
}
function admissionCores(value){
  const cores=value/1e9, shown=Number.isInteger(cores)?String(cores):cores.toFixed(1);
  return `${shown} core${shown==="1"?"":"s"}`;
}
function admissionDimensions(capacity,limits){
  const threads=admissionKnown(limits&&limits.available_threads);
  return [
    ["cpu","CPU",capacity.cpu_ns_per_second,admissionCores,`effective CPU ceiling${threads===null?"":`, ${admissionCount(threads)} threads`}`],
    ["memory","Memory",capacity.memory_bytes,admissionBytes,"lowest cgroup memory limit, or MemTotal when none is set"],
    ["handles","File handles",capacity.handles,admissionCount,"NOFILE limit minus files already open"],
    ["processes","Processes",capacity.processes,admissionCount,"bounded by free kernel tasks"],
    ["kernel_tasks","Kernel tasks",capacity.kernel_tasks,admissionCount,"free kernel tasks under pids.max and threads-max"],
    ["scratch","Scratch storage",capacity.scratch_bytes,admissionBytes,"free space on the scratch volume"],
  ].map(([key,name,metric,format,source])=>{
    const value=admissionKnown(metric);
    // Zero headroom is measured, but nothing more fits on that dimension.
    if(value===0)return {key,name,known:true,exhausted:true,ceiling:"None free",source};
    if(value!==null)return {key,name,known:true,ceiling:format(value),source};
    const reason=metric&&typeof metric.value==="string"?metric.value:"insufficient_evidence";
    return {key,name,known:false,ceiling:"Unknown",source:`${ADMISSION_UNKNOWN_WHY[reason]||"could not be read"} (${reason.replaceAll("_"," ")})`};
  });
}
function admissionList(names){
  return names.length<2?names.join(""):`${names.slice(0,-1).join(", ")} and ${names[names.length-1]}`;
}
function admissionSentence(names){
  const text=admissionList(names);
  return text.charAt(0).toUpperCase()+text.slice(1);
}
function admissionBlocked(keys){
  const blocked=new Set(keys.flatMap(key=>ADMISSION_BLOCKS[key]||ADMISSION_PATHS));
  return [...ADMISSION_PATHS,"work needing scratch space"].filter(path=>blocked.has(path));
}
// This node's view from GET /cluster/features: its admission verdict and its
// refusals. The per-node summary (`nodes[].admission.refusals_window`,
// `first_refusal_unix`) wins; a server without it still reports each
// feature's windowed `admission_refused` count and refusal times.
function admissionClusterView(report,nodeId){
  if(!report||typeof report!=="object")return null;
  const node=(Array.isArray(report.nodes)?report.nodes:[]).find(entry=>entry&&entry.node_id===nodeId);
  const admission=node&&node.admission||{};
  const unknown=Array.isArray(admission.unknown_dimensions)?admission.unknown_dimensions.filter(key=>Object.hasOwn(ADMISSION_LABELS,key)):[];
  let count=Number(admission.refusals_window), since=Number(admission.first_refusal_unix);
  if(!Number.isSafeInteger(count)){
    const end=Number(report.generated_unix), window=Number(report.window_seconds);
    const start=Number.isFinite(end)&&Number.isFinite(window)?end-window:-Infinity;
    count=0;since=NaN;
    for(const feature of Array.isArray(report.features)?report.features:[])
      for(const cell of Array.isArray(feature&&feature.nodes)?feature.nodes:[]){
        if(!cell||cell.node_id!==nodeId)continue;
        const refused=Number(cell.outcomes_window&&cell.outcomes_window.admission_refused);
        if(!Number.isSafeInteger(refused)||refused<=0)continue;
        count+=refused;
        const times=(Array.isArray(cell.recent_refusals)?cell.recent_refusals:[]).filter(entry=>entry&&entry.reason==="admission_refused"&&Number.isFinite(entry.unix)&&entry.unix>=start).map(entry=>entry.unix);
        if(!times.length&&Number.isFinite(Number(cell.last_refusal_unix)))times.push(Number(cell.last_refusal_unix));
        for(const time of times)since=Number.isFinite(since)?Math.min(since,time):time;
      }
  }
  const refusals=Number.isSafeInteger(count)&&count>0&&Number.isFinite(since)&&since>0?{count,since}:null;
  return {can_admit:admission.can_admit===false?false:admission.can_admit===true?true:null,unknown,refusals};
}
function admissionRefusalsHtml(summary,now=Date.now()){
  if(!summary)return "";
  const at=new Date(summary.since*1000);
  const time=at.toLocaleTimeString([],{hour:"2-digit",minute:"2-digit",hourCycle:"h23"});
  const day=at.toDateString()===new Date(now).toDateString()?"":`${at.toLocaleDateString([],{month:"short",day:"numeric"})} `;
  return `Seen since ${esc(day+time)} · ${esc(admissionCount(summary.count))} refusal${summary.count===1?"":"s"}. <a href="#/settings/cluster/cluster-features">Show recent refusals</a>`;
}
function admissionAge(ms){
  const seconds=Math.round(ms/1000);
  return seconds<120?`${seconds} s`:seconds<7200?`${Math.round(seconds/60)} min`:`${Math.round(seconds/3600)} h`;
}
// The endpoint may be absent (an older node) or not answer; the card then
// stands on the local sample alone rather than guessing a cluster view.
async function loadAdmissionCluster(generation,sys){
  try{
    const report=await api("/cluster/features");
    if(ADMISSION_CLUSTER.generation!==generation||!settingsCurrent(generation,"system"))return;
    ADMISSION_CLUSTER.view=admissionClusterView(report,sys.node_id);
    const parts=systemResourcesStatus(sys);
    replaceSystemCard("system-resources-verdict",parts.head);
    replaceSystemCard("system-resources-facts",parts.facts);
  }catch(_){/* No cluster view; the local capacity table is the evidence. */}
}
// A disclosure row in the Resources card, in the System page's capability style.
function resourceRow(attr,label,state,tone,detail){
  return `<details class="system-capability" ${attr}><summary><span>${esc(label)}</span><span class="system-state ${tone}">${state}</span></summary><div class="system-detail">${detail}</div></details>`;
}
function resourceKv(pairs){
  return `<div class="system-kv">${pairs.filter(Boolean).map(([key,value])=>`<span>${esc(key)}</span><span>${value}</span>`).join("")}</div>`;
}
// A count the server may not have reported. Unknown is never drawn as zero.
function resourceCount(value){
  return Number.isSafeInteger(value)&&value>=0?value:null;
}
function resourceUnknown(reason){
  return `<span class="system-warn">Unknown</span>${reason?` · ${esc(String(reason).replaceAll("_"," "))}`:""}`;
}
/** @param {any} value @param {(value:any)=>string} [format] */
function resourceMetric(value,format=String){
  return value&&value.state==="known"?esc(format(value.value)):resourceUnknown(value&&value.value||"insufficient_evidence");
}
// Exact bytes, with the readable size as the shorter visible text.
function resourceBytes(value){
  const bytes=resourceCount(value);
  return bytes===null?resourceUnknown():`<span title="${esc(bytes.toLocaleString("en-US"))} bytes">${esc(admissionBytes(bytes))}</span>`;
}
function resourceKnownBytes(metric){
  return metric&&metric.state==="known"?resourceBytes(Number(metric.value)):resourceMetric(metric);
}
function resourcePlural(value,word,plural=`${word}s`){
  const count=resourceCount(value);
  return count===null?`${resourceUnknown()} ${plural}`:`${count.toLocaleString("en-US")} ${count===1?word:plural}`;
}
// Copy cleanup holds: the exact reserved units, without rounding away a small
// nonzero charge. The readable size is a secondary hint, never the value.
function resourceCopyCleanupRow(holds){
  if(holds===undefined)return ""; // Older servers do not report this inventory.
  if(!Array.isArray(holds))return resourceRow('data-resource="cleanup"',"Copy cleanup",'<span class="system-warn">Unknown</span>',"",
    "<p>Copy cleanup details are unavailable; no empty inventory is implied.</p>");
  if(!holds.length)return ""; // Stated as "None held" under Reservations.
  const unit=(value,suffix,hint)=>{
    const count=resourceCount(value);
    return count===null?'<span class="system-warn">Unknown</span>':`${esc(count.toLocaleString("en-US"))}${suffix}${hint&&count>0?`<span class="muted"> · ${esc(hint(count))}</span>`:""}`;
  };
  const detail=holds.map(hold=>{
    const charge=hold.held_resources||{};
    return resourceKv([["Preparation",`<code>${esc(hold.preparation_id||"Unknown")}</code>${hold.graph_id?` · graph <code>${esc(hold.graph_id)}</code>`:" · graph identity unavailable"}`],["Reason",esc(hold.reason||"Cleanup outcome is unknown")]])
      +'<p class="system-sublabel">Still reserved</p>'
      +resourceKv([["CPU",unit(charge.cpu_ns_per_second," ns per second",admissionCores)],["Memory",unit(charge.peak_memory_bytes," bytes",admissionBytes)],["Handles",unit(charge.handles,"")],["Processes",unit(charge.processes,"")],["Hardware slots",unit(charge.hardware_slots,"")],["Tuner slots",unit(charge.tuner_slots,"")],["Scratch storage",unit(charge.scratch_bytes," bytes",admissionBytes)]]);
  }).join('<hr class="system-rule">');
  return resourceRow('data-resource="cleanup"',"Copy cleanup",`${holds.length} held for reconciliation`,"system-warn",
    `${detail}<p>These allocations stay reserved until their owners and custody can be reconciled. A restart alone does not release this charge.</p>`);
}
// Snapshot of the actual node owner, as one row. Unknown observations and
// missing owners stay visible; nothing here starts work or changes settings.
function resourceReservationsRow(owner){
  const ledger=owner.accounting, custody=owner.unreconciled_custody, plan=owner.planning, containment=owner.producer_containment, history=owner.history, latest=history&&history.latest, cleanup=owner.copy_cleanup;
  const held=ledger?resourceCount(ledger.held):null, uncertain=ledger?resourceCount(ledger.unknown_held):null;
  const summary=!ledger?'<span class="system-warn">Accounting is unknown</span>'
    :`${held===null?'<span class="system-warn">Unknown</span> held':held?`${held.toLocaleString("en-US")} held`:"None held"}${uncertain===null?' · <span class="system-warn">uncertain Unknown</span>':uncertain?` · <span class="system-warn">${uncertain.toLocaleString("en-US")} uncertain</span>`:""}`;
  const state=`${summary}${custody===true?' · <span class="system-warn">custody unresolved</span>':""}`;
  const latestText=latest?(()=>{
    const cpu=Number(latest.summary&&latest.summary.max_cpu_ns_per_unit);
    return `${esc(latest.phase)} · ${Number.isFinite(cpu)?`${esc((cpu/1e9).toFixed(2))} CPU-seconds per segment`:resourceUnknown()} · ${resourceBytes(latest.summary&&latest.summary.max_observed_resident_bytes)} resident · sampled ${admissionKnown(latest.age_ms)===null?resourceUnknown(latest.age_ms&&latest.age_ms.value):`${esc(admissionAge(admissionKnown(latest.age_ms)))} ago`}`;
  })():null;
  const accounting=ledger?[
    ["Held",held===null?resourceUnknown():esc(held.toLocaleString("en-US"))],
    ["Uncertain",uncertain===null?resourceUnknown():esc(uncertain.toLocaleString("en-US"))],
    ["Reserved memory",resourceBytes(ledger.used&&ledger.used.peak_memory_bytes)],
    ["Peak memory seen",resourceKnownBytes(ledger.managed_memory_peak_bytes)],
    ["Peak kernel tasks seen",resourceMetric(ledger.managed_kernel_task_peak,value=>Number(value).toLocaleString("en-US"))],
    Number.isSafeInteger(ledger.planning_metadata_held)?["Planning metadata",`${esc(ledger.planning_metadata_held)} held roles · ${resourceKnownBytes(ledger.planning_metadata_reserved_bytes)} reserved, included above; reports and cleanup records stay charged until their last owner is gone`]:null,
  ]:[];
  const detail=(ledger?"":`<p>Accounting is unknown (${esc(String(owner.state||"unknown").replaceAll("_"," "))}).</p>`)+resourceKv([
    ...accounting,
    plan?["Planning work",`${resourcePlural(plan.metadata_owners,"metadata owner")} · ${resourcePlural(plan.native_roles_held,"native role")} held · ${resourcePlural(plan.original_tasks_pending,"original task")} pending · ${resourcePlural(plan.cleanup_requested,"cleanup request")}${plan.uncertain_native_owners===0?"":` · <span class="system-warn">${resourcePlural(plan.uncertain_native_owners,"uncertain native owner")}</span>`}`]
      :plan===null?["Planning work","Unavailable; no empty inventory is implied"]:null,
    Array.isArray(cleanup)&&!cleanup.length?["Copy cleanup","None held"]:null,
    ["Startup custody",custody===true?'<span class="system-warn">Unreconciled</span> · held and charged; only that job’s resources are withheld, everything else serves':custody===false?"Nothing unreconciled":"Unknown"],
    containment?["Process isolation",containment.available===true?"Available · supported video producers can run in bounded cgroups":containment.available===false?`Off · video producers run as ordinary processes: ${containment.reason?esc(containment.reason):resourceUnknown()}`:resourceUnknown()]:null,
    ["Service history",history?`${resourcePlural(history.classes,"class","classes")} · ${resourceCount(history.recent_classes)===null?resourceUnknown():esc(history.recent_classes)} recent · ${history.storage?esc(history.storage):resourceUnknown()}`:"Unknown"],
    latest?["Latest sample",latestText]:history?["Latest sample","None recorded"]:null,
  ]);
  return resourceRow('data-resource="reservations"',"Reservations",state,held?"":"muted",
    `${detail}<p>Counts this node’s Linux producers and counted direct reads only; other playback paths are outside this accounting. Reservations are allocations, not measured memory. A producer with an unknown peak runs alone and has no proven hard bound.</p>`);
}
// The verdict in the header, and the facts under the limits. The header never
// says Admitting while this node cannot admit: an unknown or exhausted
// dimension, a native overage fence, or the cluster's own cannot-admit verdict
// (which counts even when this sample reads every dimension: the two are
// different samples, and coordinators act on the cluster's). An old sample is
// not a green verdict.
function systemResourcesStatus(sys){
  const owner=sys&&sys.resource_ownership;
  const head=(text,tone)=>`<div class="system-heading" id="system-resources-verdict"><h2>Resources</h2>${text?`<span class="system-small ${tone}">${text}</span>`:""}</div>`;
  const facts=(body,foot="")=>`<div id="system-resources-facts">${body}${foot?`<p class="system-small muted system-resource-foot">${foot}</p>`:""}</div>`;
  if(!owner)return {head:head("",""),facts:facts("")}; // Compatible with an older server response.
  if(sys.platform==="macos")return {head:head("Not measured on macOS","muted"),facts:facts("","The resource ledger is Linux-only by design; this Mac plays and transcodes without it.")};
  const ledger=owner.accounting, capacity=ledger&&ledger.capacity;
  const fenced=ledger&&ledger.native_overage_fenced===true;
  const fence=fenced?'<div class="system-attention system-resource-notice" role="status"><strong>New native work is paused.</strong><p>An owned operation exceeded its reserved resources. Its custody and extra charge remain held; check storage and the reservations below before retrying.</p></div>':"";
  const ownership=resourceReservationsRow(owner)+resourceCopyCleanupRow(owner.copy_cleanup);
  if(!capacity)return {head:head(fenced?"Cannot admit · paused after an overage":"Capacity unavailable",fenced?"system-bad":"system-warn"),
    facts:facts(`${fence}<div class="system-resource-rows">${ownership}</div>`,`Capacity is unavailable (${esc(String(owner.state||"unknown").replaceAll("_"," "))}); no ceiling is implied.`)};
  const current=typeof PAGE_RENDER_GENERATION!=="undefined"&&ADMISSION_CLUSTER.generation===PAGE_RENDER_GENERATION;
  if(!current&&typeof PAGE_RENDER_GENERATION!=="undefined"&&typeof api==="function"){
    const generation=PAGE_RENDER_GENERATION;
    ADMISSION_CLUSTER={generation,view:null};
    // The panel's HTML is in the document by the time this microtask runs.
    queueMicrotask(()=>loadAdmissionCluster(generation,sys));
  }
  const cluster=current?ADMISSION_CLUSTER.view:null;
  const dims=admissionDimensions(capacity,sys.resource_limits), unknown=dims.filter(dim=>!dim.known), exhausted=dims.filter(dim=>dim.exhausted);
  const clusterSays=Boolean(cluster&&cluster.can_admit===false);
  const clusterUnknown=clusterSays?cluster.unknown.filter(key=>!unknown.some(dim=>dim.key===key)):[];
  const unknownKeys=[...unknown.map(dim=>dim.key),...clusterUnknown];
  const names=unknownKeys.map(key=>ADMISSION_LABELS[key]);
  const refusal=unknownKeys.length?`${names.join(", ")} unknown`:fenced?"paused after an overage":exhausted.length?`${exhausted.map(dim=>ADMISSION_LABELS[dim.key]).join(", ")} exhausted`:clusterSays?"reported by the cluster":"";
  // An unknown sample age is not a fresh sample either.
  const age=admissionKnown(ledger.capacity_observation_age_ms), old=age===null||age>1000;
  const verdict=refusal?head(`Cannot admit · ${esc(refusal)}`,"system-bad"):old?head("Admitting at last sample","muted"):head("✓ Admitting new work","system-good");
  const refusals=cluster&&cluster.refusals?`<p id="system-admission-refusals">${admissionRefusalsHtml(cluster.refusals)}</p>`:"";
  const notice=(title,body)=>`<div class="system-attention system-resource-notice" role="status"><strong>${esc(title)}</strong>${body}${refusals}</div>`;
  const fromCluster=clusterUnknown.length?`<p class="muted">The cluster’s last read of this node found ${esc(admissionList(clusterUnknown.map(key=>ADMISSION_LABELS[key])))} unknown; the sample below may be newer.</p>`:"";
  const warning=unknownKeys.length?notice(`${admissionSentence(names)} ${unknownKeys.length===1?"is":"are"} unknown, so this node refuses:`,`<p>${esc(admissionBlocked(unknownKeys).join(" · "))}</p>${fromCluster}`)+fence
    :fenced?fence.replace("</div>",`${refusals}</div>`)
    :exhausted.length?notice(`${admissionSentence(exhausted.map(dim=>ADMISSION_LABELS[dim.key]))} ${exhausted.length===1?"has":"have"} nothing free, so this node refuses:`,`<p>${esc(admissionBlocked(exhausted.map(dim=>dim.key)).join(" · "))}</p>`)
    :clusterSays?notice("The cluster reports that this node cannot admit.","<p>Every dimension below is measured; the cluster read a different sample.</p>"):"";
  const rows=dims.map(dim=>{
    const bad=!dim.known||dim.exhausted;
    return resourceRow(`data-admission-dimension="${dim.key}"`,dim.name,esc(dim.ceiling),bad?"system-bad":"",
      resourceKv([[dim.known?"Measured from":"Why",esc(dim.source)],[bad?"Refused meanwhile":"Used by",esc(bad?admissionBlocked([dim.key]).join(" · "):ADMISSION_USED_BY[dim.key])]]));
  }).join("");
  const sampled=age===null?"Sample age unknown; the node reads these again before each admission.":age<1000?`Sampled ${esc(admissionAge(age))} ago.`:`Sampled ${esc(admissionAge(age))} ago${old?"; the node reads these again before each admission, so an idle node shows its last sample":""}.`;
  return {head:verdict,facts:facts(`${warning}<div class="system-resource-rows">${rows}${ownership}</div>`,sampled)};
}
// The two limits, in their own mount inside the card. Only changed choices
// are sent; the absent/automatic/explicit/legacy states stay distinct.
function resourceLimitsHtml(settings){
  const report=settings&&settings.transcode_capacity_settings;
  if(!report)return "";
  const fields=[["hardware_sessions","Hardware encoder sessions","0 turns hardware encoding off."],["software_pool_threads","Software transcoding budget","0 runs one saturating software job at a time; it does not turn software playback off. Thread width is not measured CPU demand."]];
  const states=fields.map(([key,label])=>[key,label,report[key]||{}]);
  const rows=states.map(([key,label,limit],index)=>{
    const mode=["explicit","legacy_ambiguous"].includes(limit.state)?limit.state:"automatic";
    const value=limit.stored_value==null?"":String(limit.stored_value);
    return `<label data-capacity-row="${key}" data-initial-mode="${mode}" data-initial-value="${esc(value)}">${esc(label)}<span class="system-limit"><select data-capacity-mode aria-label="${esc(label)} mode" onchange="capacityChoiceChanged(this)">${mode==="legacy_ambiguous"?'<option value="legacy_ambiguous" selected>Saved value · confirm</option>':""}<option value="automatic"${mode==="automatic"?" selected":""}>Automatic</option><option value="explicit"${mode==="explicit"?" selected":""}>Set a limit</option></select><input data-capacity-value type="number" min="0" step="1" value="${esc(value)}" aria-label="${esc(label)} limit" title="${esc(fields[index][2])}" oninput="capacityChoiceChanged(this)"${mode==="automatic"?" hidden":""}></span></label>`;
  }).join("");
  const has=state=>states.filter(([,,limit])=>limit.state===state).map(([,label])=>label);
  const legacy=has("legacy_ambiguous"), explicit=has("explicit"), absent=has("absent"), automatic=has("automatic");
  const zero=legacy.length||explicit.length?" A limit of 0 turns hardware encoding off; for software it runs one saturating job at a time and does not turn software playback off.":"";
  const status=settings.transcode_capacity_revision==null?"Provenance schema unavailable; saved legacy limits remain enforced. Reload after the store is upgraded."
    :[legacy.length?`<span class="system-warn">${esc(admissionList(legacy))} ${legacy.length===1?"has":"have"} an older saved value that needs a choice:</span> keep it as a limit or switch to Automatic.`:"",
      explicit.length?"A set limit is never overridden by Automatic.":"",
      automatic.length||absent.length?"Automatic sizes these from this node’s hardware.":"",
      absent.length?`${esc(admissionList(absent))}: no node-local default has been saved as a cluster limit.`:"",
      "Physical safety limits always apply."].filter(Boolean).join(" ")+zero;
  return `<div class="system-preference system-limits" id="system-capacity-form" data-revision="${esc(settings.transcode_capacity_revision??"")}">${rows}<button onclick="saveResourceCapacity(this)">Save</button></div><p class="system-pref-status muted" id="system-capacity-status" role="status" aria-live="polite">${status}</p>`;
}
// The whole card. Hidden only while it has nothing to say (an older server
// with no ownership report, before the limits arrive).
function systemResourcesCard(sys,settings){
  const parts=systemResourcesStatus(sys), limits=resourceLimitsHtml(settings);
  const empty=!(sys&&sys.resource_ownership)&&!limits;
  return `<section class="card system-card" id="system-resources"${empty?" hidden":""}>${parts.head}<div id="system-capacity-settings">${limits}</div>${parts.facts}</section>`;
}
function paintResourceLimits(settings){
  const mount=document.getElementById("system-capacity-settings");
  if(!mount)return;
  mount.innerHTML=resourceLimitsHtml(settings);
  const card=document.getElementById("system-resources");
  if(card&&mount.innerHTML)card.hidden=false;
}
function resourceCapacityChanges(rows){
  const changes={};
  for(const row of rows){
    const mode=row.querySelector("[data-capacity-mode]").value;
    const text=row.querySelector("[data-capacity-value]").value;
    if(mode===row.dataset.initialMode&&(mode!=="explicit"||text===row.dataset.initialValue))continue;
    if(mode==="automatic"){changes[row.dataset.capacityRow]={mode};continue;}
    if(mode!=="explicit")continue;
    const value=Number(text);
    if(text.trim()===""||!Number.isSafeInteger(value)||value<0)throw new Error("Choose a nonnegative whole-number limit.");
    changes[row.dataset.capacityRow]={mode,value};
  }
  return changes;
}
// The number box shows only while a limit is set (or an older saved value
// still needs its choice).
function capacityChoiceChanged(field){
  const row=field&&field.closest&&field.closest("[data-capacity-row]");
  if(row){
    const mode=row.querySelector("[data-capacity-mode]").value;
    row.querySelector("[data-capacity-value]").hidden=mode==="automatic";
  }
  const status=document.getElementById("system-capacity-status");
  if(status)status.textContent="Unsaved resource choice. Automatic never saves this node’s resolved core count.";
}
async function saveResourceCapacity(button){
  const form=document.getElementById("system-capacity-form"), generation=PAGE_RENDER_GENERATION;
  if(!form)return;
  button.disabled=true;
  try{
    const changes=resourceCapacityChanges(form.querySelectorAll("[data-capacity-row]"));
    if(!Object.keys(changes).length){toast("No resource choices changed");return;}
    const revision=Number(form.dataset.revision);
    if(form.dataset.revision===""||!Number.isSafeInteger(revision))throw new Error("Reload after the provenance schema is available; legacy limits remain enforced.");
    const result=await api("/settings/transcode-capacity",{method:"PUT",body:{expected_revision:revision,...changes}});
    if(!settingsCurrent(generation,"system"))return;
    cacheSettings(result);
    paintResourceLimits(result);
    toast("Resource choices saved");
  }catch(error){if(settingsCurrent(generation,"system"))toast(error.message||"Could not save resource choices; reload before retrying.");}
  finally{button.disabled=false;}
}
function systemToneMapDetails(tm){
  if(!tm)return "";
  const verdicts=(tm.verdicts||[]).filter(row=>row.pipeline!=="cpu");
  const probes=verdicts.length?`<details class="system-probes"><summary>Processing checks</summary><div class="system-detail">${verdicts.map(row=>`<p>${esc(row.label||row.pipeline)} · ${row.passed?"Passed":row.unavailable?"Unavailable":"Not passed"}${row.rejected?` · ${esc(row.rejected)}`:""}</p>`).join("")}</div></details>`:"";
  return `${probes}${tm.census?`<details class="system-probes"><summary>Picture comparison census</summary>${censusMount(tm.census)}</details>`:""}`;
}
function systemAdditionalSupportCard(sys){
  const facts=sys.additional_media_support||[];
  const labels={ac4:"AC-4 audio",dolby_vision:"Dolby Vision",vulkan:"Vulkan / libplacebo",opencl:"OpenCL tone mapping"};
  const rows=Object.entries(labels).map(([id,label])=>{
    const fact=facts.find(row=>row.id===id)||{support_available:false,detail:"Support information has not been reported by this server."};
    return `<details class="system-capability"><summary><span>${esc(fact.label||label)}</span><span class="system-state ${fact.support_available?'system-good':'muted'}">${fact.support_available?"Available":"Unavailable"}</span></summary><div class="system-detail">${String(fact.detail||"").split("\n").map(esc).join("<br>")}</div></details>`;
  }).join("");
  return `<section class="card system-card"><h2>Additional media support</h2>${rows}</section>`;
}
function systemPerformanceCard(sys){
  const optimization=sys.transcoder_optimization||{}, comparison=optimization.comparison||optimization.report?.comparison;
  const defaults=[{id:"1080p-h264-sdr",label:"1080p H.264 SDR → 720p SDR"},{id:"4k-hevc-sdr",label:"4K HEVC SDR → 1080p SDR"},{id:"4k-hevc-hdr10",label:"4K HEVC HDR10 → 1080p SDR"}];
  const cases=comparison?.cases?.length?comparison.cases:defaults;
  const results=comparison?.results||[];
  const names={software:"CPU",nvenc:"NVIDIA NVENC",qsv:"Intel Quick Sync",vaapi:"VA-API",videotoolbox:"VideoToolbox"};
  const backends=["software",...Object.keys(names).filter(backend=>backend!=="software"&&(sys.encoders?.[backend]||results.some(row=>row.backend===backend)))];
  const complete=row=>row&&row.completion==="complete"&&!row.fallback&&Number.isFinite(row.median_seconds)&&row.median_seconds>0;
  const value=(item,backend)=>{
    if(comparison?.status==="stale")return '<span class="muted">Out of date</span>';
    const rows=results.filter(row=>row.case_id===item.id&&row.backend===backend);
    const row=rows.length===1?rows[0]:null;
    if(complete(row))return `${row.median_seconds.toFixed(2)}`;
    return row?`<span class="muted">${esc(row.fallback?"Fallback":row.completion||"Not measured")}</span>`:rows.length?'<span class="muted">See test details</span>':"—";
  };
  const path=row=>{
    const decoders={software:"CPU",videotoolbox:"VideoToolbox",cuda:"NVDEC",qsv:"Quick Sync",vaapi:"VA-API"};
    const processing={cpu:"CPU processing",vt_scale_sdr:"VideoToolbox scaling",vt_scale_hdr10:"VideoToolbox scaling",vt_tonemap_metal:"Metal tone mapping",tonemap_cuda:"CUDA tone mapping",vpp_qsv:"Quick Sync processing",tonemap_vaapi:"VA-API tone mapping",libplacebo:"Vulkan / libplacebo",libplacebo_software:"Vulkan / CPU frame transfer",libplacebo_vaapi:"Vulkan / VA-API",tonemap_opencl:"OpenCL tone mapping"};
    return [row.decoder?`${decoders[row.decoder]||row.decoder} decode`:"",row.pipeline?processing[row.pipeline]||row.pipeline:""].filter(Boolean).map(esc).join(" · ");
  };
  const details=results.map(row=>`<p><strong>${esc(cases.find(item=>item.id===row.case_id)?.label||row.case_id)} · ${esc(names[row.backend]||row.backend)}</strong><br>${path(row)}${row.decoder||row.pipeline?"<br>":""}${complete(row)?`${row.median_seconds.toFixed(2)} s${Number.isFinite(row.realtime_ratio)?` · ${row.realtime_ratio.toFixed(2)}× realtime`:""}${Number.isFinite(row.relative_to_cpu)?` · ${row.relative_to_cpu.toFixed(2)}× CPU baseline`:""}${Number.isFinite(row.cpu_percent)?` · FFmpeg process CPU ${row.cpu_percent.toFixed(0)}%`:""}`:esc(row.error||row.completion||"Not measured")}${row.device_id?` · ${esc(row.device_id)}`:""}${Number.isFinite(row.median_pipeline_seconds)?`<br>FFmpeg interval ${row.median_pipeline_seconds.toFixed(2)} s`:""}${Number.isFinite(row.median_startup_seconds)?` · Process overhead estimate ${row.median_startup_seconds.toFixed(2)} s`:""}</p>${row.command?.length?`<details class="system-probes"><summary>Command</summary><pre>${esc(row.command.map(arg=>JSON.stringify(arg)).join(" "))}</pre></details>`:""}`).join("");
  const definition=cases[0]||{}, frames=definition.frame_count||240, fps=(definition.fps_num||24)/(definition.fps_den||1), seconds=frames/fps;
  const codec=String(definition.output_codec||"h264").toUpperCase().replace("H264","H.264"), bitrate=(definition.bitrate_kbps||4000)/1000;
  const source=comparison?.fixture_source;
  const link=(url,label)=>typeof url==="string"&&/^https:\/\//.test(url)?`<a href="${esc(url)}" target="_blank" rel="noopener noreferrer">${esc(label)}</a>`:esc(label);
  const attribution=source?`<span>Source</span><span>${link(source.source_url,source.title)} · ${esc(source.attribution)} · ${link(source.license_url,source.license)} · Adapted excerpt</span>`:"";

  const status=optimization.running?"Comparison running · playback stops the test.":optimization.error||comparison?.error||"";
  return `<section class="card system-card system-performance" id="system-performance"><div class="system-heading"><h2>Playback performance</h2><span class="muted system-small">${optimization.running?"Running…":comparison?.status==="complete"?"Real-media tests complete":comparison?"Comparison incomplete":"Real-media tests not run"}</span></div>
    <div class="system-comparison-scroll"><table aria-label="Representative media comparison"><thead><tr><th>Source → output</th>${backends.map(backend=>`<th>${esc(names[backend])} (s)</th>`).join("")}</tr></thead><tbody>${cases.map(item=>`<tr><td>${esc(item.label)}</td>${backends.map(backend=>`<td>${value(item,backend)}</td>`).join("")}</tr>`).join("")}</tbody></table></div>
    <details class="system-probes"><summary>Test details</summary><div class="system-detail"><div class="system-kv"><span>Workload</span><span>${frames} frames @ ${Number.isInteger(fps)?fps:fps.toFixed(2)} fps (${Number.isInteger(seconds)?seconds:seconds.toFixed(2)} seconds)</span><span>Output</span><span>${esc(codec)} · ${bitrate} Mb/s</span><span>Pipeline</span><span>Decode → process → encode</span><span>Timing</span><span>Warm-up + median of 3 runs</span><span>Comparison</span><span>Elapsed time, FFmpeg process CPU and software fallback</span>${attribution}</div>${details}<p>FFmpeg process CPU: 100% = one CPU core; excludes GPU driver and operating-system services.</p></div></details>
    <div class="system-runline"><span class="system-small muted">Compare the same work on CPU and hardware pipelines.</span><button onclick="optimizeNodeTranscoder(this)"${optimization.running?" disabled":""}>${optimization.running?"Running comparison…":"Run comparison"}</button></div><p class="system-small ${optimization.error?'system-warn':'muted'}" id="system-comparison-status" role="status" aria-live="polite"${status?"":" hidden"}>${esc(status)}</p></section>`;
}
function nodeHwaccelChanged(){
  const status=document.getElementById("node-hwaccel-status");
  if(status)status.textContent="Unsaved preference · applies after restarting Cinema.";
}
function replaceSystemCard(id,html){
  const card=document.getElementById(id);
  if(!card)return;
  const open=Array.from(card.querySelectorAll("details")).map((node,index)=>node.open?index:-1).filter(index=>index>=0);
  card.outerHTML=html;
  const next=document.getElementById(id);
  if(next)Array.from(next.querySelectorAll("details")).forEach((node,index)=>{node.open=open.includes(index);});
}
async function optimizeNodeTranscoder(button){
  const field=/** @type {HTMLSelectElement} */(document.getElementById("node-hwaccel")), node_id=field.dataset.nodeId;
  button.disabled=true;
  try{
    await api("/system/transcoder",{method:"POST",body:{node_id}});
    if(SETTINGS_DATA.sys&&SETTINGS_DATA.sys.node_id===node_id){
      SETTINGS_DATA.sys.transcoder_optimization={...(SETTINGS_DATA.sys.transcoder_optimization||{}),running:true,error:null};
      replaceSystemCard("system-performance",systemPerformanceCard(SETTINGS_DATA.sys));
    }
  }catch(error){toast(error.message||"Could not start comparison");button.disabled=false;}
}
async function pollTranscoderOptimization(node_id,generation){
  if(!settingsCurrent(generation,"system"))return;
  try{
    const sys=await api("/system");
    if(!settingsCurrent(generation,"system")||!SETTINGS_DATA.sys||SETTINGS_DATA.sys.node_id!==node_id||sys.node_id!==node_id)return;
    SETTINGS_DATA.sys=sys;
    const field=/** @type {HTMLSelectElement|null} */(document.getElementById("node-hwaccel"));
    const draft=field?.value, focused=field&&document.activeElement===field;
    replaceSystemCard("system-versions",systemVersionsCard(sys));
    replaceSystemCard("transcoder-card",transcoderCard(sys));
    const next=/** @type {HTMLSelectElement|null} */(document.getElementById("node-hwaccel"));
    if(next&&draft&&Array.from(next.options).some(option=>option.value===draft)){
      next.value=draft;
      if(draft!==(sys.hwaccel_requested||sys.hwaccel_pref||"auto"))nodeHwaccelChanged();
      if(focused)next.focus();
    }
    replaceSystemCard("system-performance",systemPerformanceCard(sys));
  }catch(error){
    if(error&&error.status===401)throw error;
    // The Settings timer retries transient reads; retain the running state.
  }
}
async function saveNodeHwaccel(button){
  const field=/** @type {HTMLSelectElement} */(document.getElementById("node-hwaccel")), preference=field.value, node_id=field.dataset.nodeId;
  button.disabled=true;
  try{
    const result=await api("/system/transcoder",{method:"PUT",body:{node_id,preference}});
    if(SETTINGS_DATA.sys&&SETTINGS_DATA.sys.node_id===node_id){SETTINGS_DATA.sys.hwaccel_requested=preference;SETTINGS_DATA.sys.hwaccel_restart_required=result.restart_required;}
    const status=document.getElementById("node-hwaccel-status");
    if(status)status.textContent=result.restart_required?"Saved. Restart this node to apply the encoding preference.":"Saved. This encoding preference is already in effect.";
    toast("Transcoding preference saved");
  }catch(error){toast(error.message||"Could not save encoding preference");}
  finally{button.disabled=false;}
}
function systemLogsCard(){
  return `<section class="card system-card system-compact"><details id="system-logs" ontoggle="systemLogsToggled(this)"><summary><span>Logs</span><span class="system-small muted">Diagnostics</span></summary><div class="system-detail"><div class="row"><select id="loglvl" aria-label="Log severity" style="max-width:120px" onchange="refreshLogs()"><option value="info" selected>Info+</option><option value="warn">Warnings+</option><option value="error">Errors</option><option value="debug">Debug+</option></select><label class="row" style="margin:0;font-size:13px;color:var(--muted)"><input type="checkbox" id="logauto" checked style="width:auto"> auto-refresh</label><button class="ghost sm" onclick="refreshLogs()">Refresh</button></div><div class="logbox" id="logbox">Expand to load logs.</div></div></details></section>`;
}
function systemLogsToggled(details){
  if(details.open)refreshLogs();
}
function systemPanel(sys,httpsCard=""){
  const platform=sys.platform==="macos"?"macOS":sys.platform==="linux"?"Linux":sys.platform||"";
  return `<div class="system-settings"><div class="system-title"><h1>System</h1><span class="muted system-small">${esc(platform)}</span></div>${ffmpegSupportWarning(sys)}${systemAttentionHtml(sys)}${systemVersionsCard(sys)}${transcoderCard(sys)}${systemAdditionalSupportCard(sys)}${systemResourcesCard(sys,typeof SETTINGS_DATA==="undefined"?null:SETTINGS_DATA.settings)}${systemPerformanceCard(sys)}${systemStorageCard(sys)}${httpsCard}${systemLogsCard()}</div>`;
}
// Node-local HTTPS and playback restart recovery, moved from Developer on 2026-11-18.
// Addressed-node HTTPS controls are independent of replicated /settings.
function httpsSettingsMount(value,error){
  return `<div id="settings-https" class="system-settings">${httpsSettingsCard(value,error)}</div>`;
}
function httpsConnectionUrl(value,href=location.href){
  const url=new URL(href);
  if(!value?.active?.enabled) return null;
  if(url.protocol!=="https:"){url.protocol="https:";url.port=String(value.active.port);}
  url.username="";url.password="";url.pathname="/";url.search="";url.hash="";
  return url.href;
}
// While HTTPS is off and not saved to turn on, the card is one line: the name
// and its switch. Its configuration appears once it is switched on, and Save
// appears only when the form differs from what this node reported.
function httpsSettingsCard(value,error){
  const head=(text,tone)=>`<div class="system-heading"><h2>HTTPS</h2>${text?`<span class="system-small ${tone}">${text}</span>`:""}</div>`;
  if(!value) return `<section class="card system-card system-https" id="system-https">${head(error?"Unavailable":"Loading this node’s HTTPS settings…",error?"system-warn":"muted")}
    ${error?`<div class="system-runline"><span class="system-small muted" role="alert">HTTPS settings are unavailable: ${esc(error)}</span><button class="ghost" onclick="reloadHttpsSettings(this)">Reload this node</button></div>`:""}</section>`;
  const desired=value.desired,active=value.active,cert=value.certificate;
  const fields=new Set(value.overrides||[]),locked=name=>fields.has(name)?" disabled":"";
  const own=Boolean(desired.cert_file||desired.key_file);
  const [stateText,stateTone]=active.enabled&&!desired.enabled?["Turns off at next restart","system-warn"]
    :active.enabled&&value.restart_required?["On · restart to apply saved changes","system-warn"]
    :active.enabled?[`✓ On · port ${esc(active.port)}`,"system-good"]
    :desired.enabled?["Turns on at next restart","system-warn"]:["",""];
  const shown=desired.enabled||active.enabled;
  const toggle=`<input id="https-enabled" type="checkbox" aria-label="Use HTTPS for connections to this node"${desired.enabled?" checked":""}${locked("enabled")}>`;
  const title=shown?`<div class="system-heading"><h2><label class="system-https-head" for="https-enabled">HTTPS</label></h2><span class="system-https-state"><span class="system-small ${stateTone}">${stateText}</span>${toggle}</span></div>`
    :`<label class="system-flatrow system-https-head"><span>HTTPS</span>${toggle}</label>`;
  const date=seconds=>new Date(seconds*1000).toLocaleDateString("en-US",{year:"numeric",month:"short",day:"numeric",timeZone:"UTC"});
  const describe=config=>`${config.enabled?"On":"Off"} · port ${esc(config.port)} · ${config.cert_file?`<code>${esc(config.cert_file)}</code> · <code>${esc(config.key_file)}</code>`:`self-signed for ${esc((config.sans||[]).join(", "))}`}`;
  const lockedNote=fields.size?`<p class="system-pref-status muted">Set by this node’s environment and locked here: ${esc([...fields].join(", "))}. Their saved underlying values are preserved.</p>`:"";
  const config=`<div class="system-https-config"${desired.enabled?"":" hidden"}>
    <div class="system-preference"><label class="system-field-narrow">Port<input id="https-port" type="number" min="1" max="65535" value="${esc(desired.port)}"${locked("port")}></label><label>Certificate<select id="https-cert-mode"${locked("cert_file")||locked("key_file")}><option value="generated"${own?"":" selected"}>Self-signed, generated by Cinema</option><option value="own"${own?" selected":""}>My own certificate files</option></select></label></div>
    <div class="system-preference" data-https-generated${own?" hidden":""}><label>Names and addresses clients connect to, one per line · add them all before first switching on<textarea id="https-sans" rows="3"${locked("sans")}>${esc(desired.sans.join("\n"))}</textarea></label></div>
    <div data-https-own${own?"":" hidden"}><div class="system-preference"><label>Certificate chain (PEM path)<input id="https-cert" value="${esc(desired.cert_file)}"${locked("cert_file")}></label><label>Private key (PEM path)<input id="https-key" value="${esc(desired.key_file)}"${locked("key_file")}></label></div><p class="system-pref-status muted">Paths are files on the server or inside its container, never this browser’s computer.</p></div></div>`;
  const save=`<div class="system-runline system-https-save" hidden><span class="system-small system-warn">Unsaved · applies at this node’s next restart; saving never restarts Cinema.</span><span class="system-https-actions"><button class="ghost" onclick="reloadHttpsSettings(this)">Reload this node</button><button onclick="saveHttpsSettings(this)">Save</button></span></div>`;
  const rows=(cert?resourceRow('data-https="certificate"',"Certificate",`${cert.mode==="self_signed"||cert.mode==="generated"?"Self-signed":"Supplied files"} · expires ${esc(date(cert.expires_at_seconds))}`,"",
      resourceKv([["Mode",esc(cert.mode)],["Names",esc(cert.sans.join(", "))],["SHA-256",`<code>${esc(cert.sha256)}</code>`],["Expires",esc(new Date(cert.expires_at_seconds*1000).toISOString())]])
      +"<p>A generated identity keeps its key and certificate across restarts and when HTTPS is switched off and on. Changing its names, or replacing an expired one, means replacing its files while Cinema is stopped.</p>"
      +'<p><button class="ghost sm" onclick="downloadHttpsCertificate(this)">Download the public certificate chain</button></p>'):"")
    +(shown?resourceRow('data-https="applied"',"Saved and running",value.restart_required?"Restart needed":"In sync",value.restart_required?"system-warn":"muted",
      resourceKv([["Saved before environment",describe(value.saved)],["Next start",describe(desired)],["Running now",describe(active)],["Node",`<code>${esc(value.node_id)}</code> · revision <code>${esc(value.revision)}</code>`]])
      +`<p>${value.restart_required?"Saved changes require this node to restart.":"The saved configuration matches this process."} Saving never restarts the server. In Docker, re-create the container to change published ports (<code>make docker-up</code> from source or <code>make docker-image-up</code> prebuilt); restarting an existing container cannot change its ports.</p>`
      +(cert?"":"<p>No HTTPS identity is active in this process.</p>")
      +'<p><button class="ghost sm" onclick="reloadHttpsSettings(this)">Reload this node</button></p>'):"");
  const link=httpsConnectionUrl(value);
  const open=link?`<p class="system-small muted system-resource-foot"><a href="${esc(link)}" target="_blank" rel="noopener noreferrer">Open unverified HTTPS address</a> · uses this browser’s hostname and the active port. Verify this node’s identity and trust first; the new address needs its own sign-in.</p>`:"";
  const durability=value.durability_confirmed===false?'<div class="system-attention system-resource-notice" role="alert"><strong>Saved, but directory sync could not confirm crash durability.</strong><p>This revision is current; reload before saving again and check this node’s local storage.</p></div>':"";
  return `<section class="card system-card system-https${shown?"":" system-compact"}" id="system-https" oninput="httpsFormChanged()" onchange="httpsFormChanged()">${title}${shown?"":lockedNote}${config}${shown?lockedNote:""}<div class="err" id="https-error" role="alert"></div>${save}${rows?`<div class="system-resource-rows">${rows}</div>`:""}${open}${durability}</section>`;
}
// The configuration the form describes, from the loaded snapshot. Fields set
// by this node's environment are sent unchanged, preserving their masked
// saved values. Self-signed means no certificate paths.
function httpsFormDesired(snapshot){
  const desired={...snapshot.desired},fields=new Set(snapshot.overrides||[]);
  const field=id=>document.getElementById(id);
  const read=(name,id,parse)=>{
    const node=field(id);
    if(node&&!fields.has(name)) desired[name]=parse(node);
  };
  const generated=/** @type {HTMLSelectElement|null} */(field("https-cert-mode"))?.value==="generated";
  read("enabled","https-enabled",node=>node.checked);
  read("port","https-port",node=>Number(node.value));
  read("cert_file","https-cert",node=>generated?"":node.value.trim());read("key_file","https-key",node=>generated?"":node.value.trim());
  read("sans","https-sans",node=>node.value.split(/\r?\n/).map(name=>name.trim()).filter(Boolean));
  return desired;
}
// Shows the configuration while switched on, the fields for the chosen
// certificate, and Save only while the form differs from the loaded values.
function httpsFormChanged(){
  const card=document.getElementById("system-https"),snapshot=SETTINGS_DATA.https;
  if(!card||!snapshot) return;
  const on=/** @type {HTMLInputElement|null} */(document.getElementById("https-enabled"))?.checked===true;
  const own=/** @type {HTMLSelectElement|null} */(document.getElementById("https-cert-mode"))?.value==="own";
  const set=(selector,hidden)=>{const node=card.querySelector(selector);if(node)node.hidden=hidden;};
  set(".system-https-config",!on);set("[data-https-own]",!own);set("[data-https-generated]",own);
  const desired=httpsFormDesired(snapshot),keys=["enabled","port","cert_file","key_file","sans"];
  const dirty=keys.some(key=>JSON.stringify(desired[key])!==JSON.stringify(snapshot.desired[key]));
  set(".system-https-save",!dirty);
}
function applyHttpsSettings(value,error){
  const mount=document.getElementById("settings-https");
  if(mount) mount.innerHTML=httpsSettingsCard(value,error);
}
async function loadHttpsCard(generation){
  try{
    const value=await loadSettingsKey("https",generation);
    if(settingsCurrent(generation,"system")) applyHttpsSettings(value);
  }catch(error){
    if(!error?.staleHttps&&settingsCurrent(generation,"system")) applyHttpsSettings(null,error.message||"request failed");
  }
}
async function reloadHttpsSettings(btn){
  const generation=PAGE_RENDER_GENERATION;
  if(!settingsCurrent(generation,"system")) return;
  if(btn)btn.disabled=true;
  SETTINGS_HTTPS_EPOCH++;SETTINGS_LOADED.delete("https");
  await loadHttpsCard(generation);
}
async function saveHttpsSettings(btn){
  const generation=PAGE_RENDER_GENERATION,mount=document.getElementById("settings-https"),snapshot=SETTINGS_DATA.https;
  if(!snapshot||!settingsCurrent(generation,"system")||!mount) return;
  const err=document.getElementById("https-error"),desired=httpsFormDesired(snapshot);
  const epoch=++SETTINGS_HTTPS_EPOCH;
  if(err)err.textContent="";if(btn)btn.disabled=true;
  try{
    const value=await api("/system/https",{method:"PUT",body:{node_id:snapshot.node_id,revision:snapshot.revision,desired}});
    if(epoch!==SETTINGS_HTTPS_EPOCH||!settingsCurrent(generation,"system")||document.getElementById("settings-https")!==mount) return;
    SETTINGS_HTTPS_EPOCH++;
    SETTINGS_DATA.https=value;SETTINGS_LOADED.add("https");applyHttpsSettings(value);
    toast("HTTPS settings saved; restart this node to apply changes");
  }catch(error){
    if(epoch!==SETTINGS_HTTPS_EPOCH||!settingsCurrent(generation,"system")||document.getElementById("settings-https")!==mount) return;
    if(err)err.textContent=(error.message||"Save failed")+(error.status===409?" Reload this node before editing again.":"");
    if(btn)btn.disabled=false;
  }
}
async function downloadHttpsCertificate(btn){
  const generation=PAGE_RENDER_GENERATION;
  if(btn)btn.disabled=true;
  try{
    const response=await api("/system/https/certificate",{raw:true}),blob=await response.blob();
    if(!settingsCurrent(generation,"system")) return;
    const url=URL.createObjectURL(blob),link=document.createElement("a");
    link.href=url;link.download="plurx-https-certificate.pem";link.click();URL.revokeObjectURL(url);
  }catch(error){
    if(settingsCurrent(generation,"system")){
      const err=document.getElementById("https-error");if(err)err.textContent=error.message||"Certificate download failed";
    }
  }finally{if(btn&&btn.isConnected)btn.disabled=false;}
}
