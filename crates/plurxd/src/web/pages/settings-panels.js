"use strict";
// ---- settings sections ----------------------------------------------------
// Grouped by who acts on them and how often: content you manage, playback
// you tune, the server you operate, and outside services. The order here is
// the rail's order and the chip strip's order.
const SET_GROUPS=[
  ["Content",[["libraries","Libraries"],["metadata","Metadata"],["livetv","Live TV"]]],
  ["Playback",[["playback","Playback"],["subtitles","Subtitles"],["analysis","Analysis"]]],
  ["Server",[["maintenance","Maintenance"],["users","Users"],["system","System"],["cluster","Cluster"]]],
  ["Outside",[["integrations","Integrations"],["sharing","Sharing"],["remotes","Remotes & devices"]]],
  ["Developer",[["developer","Developer"]]],
];
const SET_TABS=SET_GROUPS.flatMap(([,tabs])=>tabs);
// Cards that left Developer on 2026-11-18. An old #/settings/developer/<anchor>
// link opens the tab that now holds the card (at the card where its id survives).
const DEVELOPER_MOVED={"cinema-sharing-settings":"sharing","jellyfin-compatibility-settings":"integrations",
  "enable-dolby-vision-processing":"playback","enable-display-target-hdr10":"playback","enable-output-preparation":"playback",
  "enable-vod-reorder":"playback","enable-auto-quality":"playback","enable-display-auto":"playback","enable-content-encoding":"playback",
  "enable-sdr-codecs":"playback","enable-indexing-while-serving":"analysis","enable-applied-view":"cluster","create-plan":"playback",
  "settings-https":"system","settings-source-launch":"system"};
// Every section is a route: #/settings/<section>. The bare #/settings (and
// the older #/admin) land on the last section this browser visited, so the
// address bar names the section and the back button walks between them.
function isSettingsRoute(h){ return h==="#/settings"||h==="#/admin"||(typeof h==="string"&&h.startsWith("#/settings/")); }
function settingsRouteTab(h){
  if(/^#\/settings\/(?:developer|maintenance)\/enable-subtitle-transcription$/.test(h||"")
    ||/^#\/settings\/(?:developer|playback)\/enable-subtitle-translation$/.test(h||""))return "subtitles";
  const moved=/^#\/settings\/developer\/([a-z0-9-]+)$/.exec(h||"");
  if(moved&&Object.hasOwn(DEVELOPER_MOVED,moved[1])) return DEVELOPER_MOVED[moved[1]];
  const m=/^#\/settings\/([a-z]+)(?:\/[a-z0-9-]+)?$/.exec(h||"");
  return m&&SET_TABS.some(x=>x[0]===m[1])?m[1]:null;
}
// A section route may name one element after it —
// #/settings/maintenance/subsrccard — so a link from another page
// lands on the card it means rather than the top of a long section.
function settingsRouteAnchor(h){
  const m=/^#\/settings\/[a-z]+\/([a-z0-9-]+)$/.exec(h||"");
  return m?m[1]:null;
}
// Once: after the section paints, scroll to the anchor and rewrite the address
// to the bare section, so a repaint (every refresh timer) does not scroll the
// page back under the reader.
function revealSettingsAnchor(tab){
  const anchor=settingsRouteAnchor(location.hash);
  if(!anchor) return;
  const target=document.getElementById(anchor);
  if(!target) return;
  try{ history.replaceState(null,"",`#/settings/${tab}`); }catch(e){}
  if(target.scrollIntoView) target.scrollIntoView({block:"start"});
}
function settingsTab(){
  const routed=settingsRouteTab(location.hash);
  if(routed) return routed;
  let t="libraries"; try{ t=localStorage.getItem("plurx_settings_tab")||"libraries"; }catch(e){}
  return SET_TABS.some(x=>x[0]===t)?t:"libraries";
}
// Which section the shell last painted. viewSettings compares against it to
// drop the join token on a section change, and render() uses the route to
// keep the cached aggregate across one (a tab switch is not a page load).
let SETTINGS_SHOWN_TAB=null;
// Settings cards that share a section with something that repaints the whole
// section: the Cluster page on every status change and roster refresh, the
// analysis summary after its Save. Each mount is carried across the repaint as
// the live DOM node, so an unsaved edit, the Save it enabled, an open readiness
// disclosure and focus all survive; the card's own Save replaces it from the
// server's answer, and a fresh visit to the section draws it anew.
const SETTINGS_KEPT_MOUNTS={integrations:["cinema-api-tokens"],subtitles:["subtitle-preferences","ai-subtitle-settings"],cluster:["cluster-settings","cluster-backup"],analysis:["subbackfillcard"]};
let SETTINGS_PENDING_KEEP=null;
function captureSettingsMounts(tab){
  const nodes=(SETTINGS_KEPT_MOUNTS[tab]||[]).map(id=>document.getElementById(id))
    .filter(node=>node&&node.dataset.state!=="loading");
  const active=document.activeElement;
  return {tab,nodes,focus:nodes.some(node=>node.contains(active))?active:null};
}
// A mount that is still waiting for /settings is never kept over one that has
// it; an error stays until the data arrives, so a repaint cannot turn
// "unavailable" back into a "Loading…" that nothing will ever finish.
function restoreSettingsMounts(keep){
  for(const node of keep.nodes){
    const fresh=document.getElementById(node.id);
    if(!fresh) continue;
    if(node.dataset.state==="error"&&fresh.dataset.state==="ready") continue;
    fresh.replaceWith(node);
  }
  if(keep.focus&&keep.focus.isConnected&&keep.focus.focus) keep.focus.focus();
}
function setSettingsTab(t){
  if(t===settingsTab()) return;
  if(!SET_TABS.some(x=>x[0]===t)) return;
  location.hash=`#/settings/${t}`;
}
function retrySettingsTab(){
  clearInterval(PAGE_TIMER); PAGE_TIMER=null;
  viewSettings(++PAGE_RENDER_GENERATION,false);
}
function renderSettings(){
  // Settings work resolves asynchronously. The selected tab survives in
  // localStorage after navigation, so it cannot prove this route is still on
  // screen; a late cluster read or mutation must not repaint another page.
  if(!isSettingsRoute(location.hash)) return;
  const d=SETTINGS_DATA;
  const tab=settingsTab();
  const manifest=settingsManifest(tab);
  if(!manifest.required.every(key=>SETTINGS_LOADED.has(key))) return;
  const keep=SETTINGS_PENDING_KEEP&&SETTINGS_PENDING_KEEP.tab===tab?SETTINGS_PENDING_KEEP:captureSettingsMounts(tab);
  SETTINGS_PENDING_KEEP=null;
  document.getElementById("main").innerHTML=`<div class="setlayout"><nav class="settabs" aria-label="Settings sections">${settingsTabsHtml(tab)}</nav><div class="adminwrap${tab==="cluster"?" clusterwrap":""}" id="setbody">${settingsPanel(tab,d)}</div></div>`;
  restoreSettingsMounts(keep);
  revealSettingsAnchor(tab);
  if(tab==="remotes")cinemaRemoteLoadManagement();
  if(tab==="integrations")accessTokensMount();
  if(tab==="cluster"&&settingsClusterEnabled()) return refreshClusterLogs();
}
function settingsPanel(tab,d){
  if(tab==="metadata")     return metadataPanel(d.settings,d.developerReadiness);
  if(tab==="playback")     return playbackPanel(d.settings,d.developerReadiness);
  if(tab==="subtitles")    return aiSubtitleSettingsPanel(d.subtitlePreferences,d.aiSubtitles);
  if(tab==="livetv")       return liveTvPanel(d.settings,d.developerReadiness);
  if(tab==="analysis")     return analysisSettingsPanel(d.settings,d.analysis,d.developerReadiness);
  if(tab==="maintenance")  return maintenancePanel(d.settings,d.dvConversions,d.developerReadiness);
  if(tab==="users")        return usersPanel(d.users,d.settings);
  if(tab==="system")       return systemPanel(d.sys,httpsSettingsMount(d.https),sourceLaunchMount(d.sourceLaunch));
  if(tab==="cluster")      return clusterPanel(d);
  if(tab==="sharing")      return sharingManagementPanel(d);
  if(tab==="remotes")      return remotesPanel(d.settings,d.developerReadiness);
  if(tab==="integrations") return integrationsPanel(d.settings,d.trakt);
  if(tab==="developer")    return developerPanel(d.settings,d.developerReadiness);
  return librariesPanel(d.libs,d.status,d.settings,d.dvConversions);
}
// The section header: name, one line of summary, the section's bulk actions.
function setHead(title,summary,tools){
  return `<div class="sethead"><div><h1>${esc(title)}</h1>${summary?`<p>${summary}</p>`:""}</div>${tools?`<div class="row">${tools}</div>`:""}</div>`;
}
// A card is the unit of saving. Its Save stays disabled until something inside
// it changes; the footer names the state so a half-edited page cannot be
// mistaken for a saved one. Cards marked `local` save on change and opt out.
function markSetCard(el){
  const card=el&&el.closest?el.closest(".setcard"):null;
  if(!card||card.classList.contains("local")) return;
  card.dataset.revision=String(Number(card.dataset.revision||0)+1);
  card.classList.add("dirty");
  const save=card.querySelector(".setfoot button.primary"); if(save) save.disabled=false;
  const state=card.querySelector(".setfoot .setstate"); if(state) state.textContent="Unsaved changes";
}
function setCardSaved(el,label){
  const card=el&&el.closest?el.closest(".setcard"):null;
  if(!card) return;
  card.classList.remove("dirty");
  const save=card.querySelector(".setfoot button.primary"); if(save) save.disabled=true;
  const state=card.querySelector(".setfoot .setstate"); if(state) state.textContent=label||"Saved";
}
function setCardFoot(saveFn,extra){
  return `<div class="setfoot"><button class="primary sm" disabled onclick="${saveFn}(this)">Save</button>${extra||""}<span class="setstate">Saved</span></div>`;
}
function setCard(body,opts){
  const o=opts||{};
  return `<div class="card setcard${o.local?" local":""}"${o.id?` id="${o.id}"`:""} oninput="markSetCard(this)" onchange="markSetCard(this)">${body}</div>`;
}
function cardHead(title,sub,tools){
  return `<div class="cardhead"><div><h2 class="section">${title}</h2>${sub?`<p class="sub">${sub}</p>`:""}</div>${tools?`<div class="cardtools">${tools}</div>`:""}</div>`;
}
function togRow(id,label,note,checked,attrs){
  return `<label class="tog" for="${id}"><span>${label}${note?`<small>${note}</small>`:""}</span><input type="checkbox" id="${id}"${checked?" checked":""}${attrs?" "+attrs:""}></label>`;
}
function togSelect(id,label,note,options,value,title){
  return `<label class="tog" for="${id}"><span>${label}${note?`<small>${note}</small>`:""}</span>${everySelect(id,options,value,title||label)}</label>`;
}
// Intervals in minutes. Nothing under 15 — the server refuses it, because a
// real library scanned every minute is a NAS denial-of-service on a timer.
const SCAN_EVERY=[[0,"Never"],[15,"15 min"],[30,"30 min"],[60,"1 hour"],[180,"3 hours"],[360,"6 hours"],[720,"12 hours"],[1440,"Daily"]];
const REFRESH_EVERY=[[0,"Never"],[1440,"Daily"],[10080,"Weekly"],[43200,"Monthly"]];
function everySelect(id,options,value,title){
  return `<select id="${id}" class="every" title="${esc(title)}">${
    options.map(([v,label])=>`<option value="${v}"${Number(value)===v?' selected':''}>${esc(label)}</option>`).join("")}</select>`;
}
// The per-library schedule lives in the row's drawer with everything else
// that configures the library; the row itself only reports.
// A library at Never relies on every Curator notification arriving. New
// libraries start at six hours; older ones keep Never until someone opts in
// here, and the drawer says what Never costs (pipeline contract v2 §5.2).
function libScheduleFields(l){
  const last=l.last_scan_at?`<div><label>&nbsp;</label><span class="muted" style="font-size:12px">last scan ${esc(agoLabel(l.last_scan_at))}</span></div>`:'';
  const never=Number(l.scan_interval_mins)===0?`<div class="schednever"><span class="muted" style="font-size:12px">${esc("Never: a missed Curator notification is found only by a manual scan, or at startup if 'Scan every library at startup' is on (it is off by default).")}</span> <button class="btn sm" type="button" onclick="enableReconcile(${l.id},this)">Enable 6-hourly reconcile</button></div>`:'';
  return `<div><label for="sched-scan-${l.id}">Scan for changes</label>${everySelect(`sched-scan-${l.id}`,SCAN_EVERY,l.scan_interval_mins,"How often to look for new & changed files")}</div>
    <div><label for="sched-ref-${l.id}">Refresh art</label>${everySelect(`sched-ref-${l.id}`,REFRESH_EVERY,l.refresh_interval_mins,"How often to re-fetch metadata for everything — heavy; days, not hours")}</div>${last}${never}`;
}
function agoLabel(ts){
  const s=Math.max(0,Math.floor(Date.now()/1000)-ts);
  if(s<90) return "just now";
  if(s<5400) return `${Math.round(s/60)} min ago`;
  if(s<172800) return `${Math.round(s/3600)}h ago`;
  return `${Math.round(s/86400)}d ago`;
}
const RETRY_EVERY=[[0,"Never"],[360,"6 hours"],[720,"12 hours"],[1440,"Daily"],[10080,"Weekly"]];
// Shorter buckets than the rest: this job is on by default, and a missing
// poster is visible on every screen the item appears on.
const ART_EVERY=[[0,"Never"],[30,"30 minutes"],[60,"Hourly"],[360,"6 hours"],[1440,"Daily"]];
const CLEAN_EVERY=[[0,"Never"],[60,"Hourly"],[360,"6 hours"],[1440,"Daily"]];
function maintenancePanel(settings,dv,readiness){
  if(!ME||!ME.is_admin||!settings) return '';
  const jobs=setCard(`${cardHead("Scheduled jobs","All off by default except missing-artwork retries. Each one leaves no trace a normal scan would notice, which is why it needs a timer of its own.")}
    ${togSelect("job-probe","Retry unreadable files","Re-probe anything scanned without codec or duration — the fix (permissions, a remounted share) is invisible to a scan.",RETRY_EVERY,settings.probe_retry_mins,"Re-run ffprobe on files whose media details were never read")}
    ${togSelect("job-art","Retry missing artwork","Re-fetch posters a provider matched but never delivered, so a blank card does not stay blank until someone refreshes the library by hand.",ART_EVERY,settings.artwork_retry_mins,"Re-fetch posters for items a provider matched but that never got an image")}
    ${togSelect("job-clean","Clean transcode cache","Delete working directories a crash or a host reboot left behind, which no live session will ever claim.",CLEAN_EVERY,settings.transcode_cleanup_mins,"Delete leftover transcode working directories no session owns")}
    ${togRow("job-boot","Scan every library at startup","About 30 seconds after the server starts — a server switched off while files landed doesn't notice them until its next scheduled run.",settings.scan_on_startup)}
    ${setCardFoot("saveMaintenance")}`);
  return `${setHead("Maintenance","Background work this node does on its own: what is scheduled, what it costs, and where to turn it off.")}
    <div class="setgrid2">${jobs}${precachePanel(settings)}${subtitleStorePanel(settings)}${subtitleStoredSourcesCard(settings,readiness)}${dvDiskPanel(settings,dv)}${windowsServerCard(settings,readiness)}${telemetryPanel(settings)}</div>`;
}
const PRODUCE_EVERY=[[0,"Never"],[360,"6 hours"],[720,"12 hours"],[1440,"Daily"]];
const CACHE_SIZES=[0,10,25,50,100,250,500,1000];
function precachePanel(settings){
  const used=settings.cache_used_bytes||0;
  const state = settings.cache_max_gb
    ? `${fmtBytes(used)} of ${settings.cache_max_gb} GB used`
    : `off${used?` — ${fmtBytes(used)} still stored, cleared on the next sweep`:""}`;
  return setCard(`${cardHead("Playback cache","One disk budget for playback renditions, pre-transcodes, subtitles and temporary playback output. Old unused files are evicted first; active playback stays protected.",`<span class="pill${settings.cache_max_gb?" ok":""}">${esc(state)}</span>`)}
    <div class="setfields">
      <div><label for="cache-produce">Look for work</label>${everySelect("cache-produce",PRODUCE_EVERY,settings.cache_produce_mins,"How often to check what's worth encoding ahead of time")}</div>
      <div><label for="cache-gb">Disk budget</label><select id="cache-gb" class="every" title="Total disk space all playback caches may occupy before unused files are evicted">
          ${CACHE_SIZES.map(n=>`<option value="${n}"${Number(settings.cache_max_gb)===n?' selected':''}>${n?n+" GB":"Off"}</option>`).join("")}
        </select></div>
    </div>
    <div class="hint"><b>It shares the encoder with live playback and always loses:</b> the moment anyone presses play it stops and hands the hardware over, picking up later from where it stopped. Only sources nothing plays natively are worth it (4K, HDR, HEVC); an ordinary 1080p file is skipped. A budget of <b>Off</b> stops new cache writes and clears unused cached files. Active files stay protected until released. What it is doing right now is on Activity.</div>
    ${setCardFoot("savePrecache")}`);
}
// Stored subtitle tracks: the subtitle-source store's footprint on this node,
// and what its producer — the fragment-index pass keeping each PGS track it
// reads — is doing now. Background work on real disks says here what it is,
// why it chose the work, what it costs, whether it can run, and where to turn
// it off. Read-only: the switch is the next card, beside its readiness rows,
// and the link lands on it.
function subtitleStorePanel(settings){
  const SUBSRC_SWITCH_LINK=`<a href="#/settings/maintenance/subsrccard">Keep and read stored PGS tracks</a>`;
  const d=settings.subtitle_store||{};
  const on=settings.subtitle_stored_sources!==false;
  const gate=d.gate||{open:true};
  const concern=on&&gate.open===false;
  const fp=d.footprint;
  const plural=(n,word)=>`${n} ${word}${n===1?"":"s"}`;
  const size=fp?`${fmtBytes(fp.bytes)||"0 B"} · ${plural(fp.directories,"file")}`:"not measured yet";
  const pill=!on?`<span class="pill">off</span>`
    :concern?`<span class="pill warn">readiness concern</span>`
    :`<span class="pill ok">${esc(size)}</span>`;
  const why=concern?`<div class="setwarn">⚠ <b>Review stored-track readiness:</b> ${esc(gate.reason||"a requirement is not met")}. The observations are advisory on ${SUBSRC_SWITCH_LINK}.</div>`:"";
  const ago=d.footprint_age_ms!=null?` (measured ${fmtDur(d.footprint_age_ms)||"just now"}${d.footprint_age_ms>=1000?" ago":""})`:"";
  const measured=fp
    ? `<p class="hint">On this node the store holds <b>${esc(size)}</b>${esc(ago)}, within the shared ${fmtBytes(d.cap_bytes)||"—"} playback budget; unused files compete with the other playback caches for eviction.</p>`
    : Number(settings.vod_index_mins)===0
      ? `<p class="hint">The store's size on this node is not measured: background analysis is paused (Settings → Analysis), and the sweep that measures the store runs with each analysis pass. Stored tracks share the ${fmtBytes(d.cap_bytes)||"—"} playback budget.</p>`
      : `<p class="hint">The store's size on this node is not measured yet: the next background analysis pass's sweep measures it. Stored tracks share the ${fmtBytes(d.cap_bytes)||"—"} playback budget.</p>`;
  const riding=d.riding||[];
  const rideTitle=r=>{
    const name=esc(r.title||`File ${r.file_id}`);
    return r.item_id?`<a href="#/item/${esc(r.item_id)}">${name}</a>`:name;
  };
  const rides=riding.length
    ? `<ul class="subsrc-rides">${riding.map(r=>`<li><b>${rideTitle(r)}</b>: keeping ${plural(r.tracks,"PGS track")}, ${fmtBytes(r.bytes_written)||"0 B"} written so far · running ${fmtDur(r.running_ms)||"just now"}</li>`).join("")}</ul>`
    : `<p class="hint">No index pass on this node is keeping PGS tracks right now.</p>`;
  const since=`Since this process started: ${plural(d.tracks_attempted||0,"track")} attempted — ${d.kept||0} kept, ${d.empty||0} with no cues, ${d.malformed||0} malformed, ${d.transient||0} to retry — and ${fmtBytes(d.bytes_written)||"0 B"} written${d.files_not_riding?`; ${plural(d.files_not_riding,"file")} indexed without it after a riding pass failed`:""}${d.discarded_switch_off?`; ${d.discarded_switch_off} riding pass${d.discarded_switch_off===1?"":"es"} finished after it was turned off and kept nothing`:""}.`;
  return setCard(`${cardHead("Stored subtitle tracks","While a file is indexed on this node, the index pass also keeps each PGS subtitle track it reads, so a burned or overlaid PGS subtitle never has to read the whole file again.",pill)}
    ${why}
    <div class="hint"><b>Why this work:</b> the index pass already reads every packet of the file, so keeping the subtitle packets costs a few megabytes of disk per film and no extra read.</div>
    ${measured}
    ${rides}
    <p class="hint">${esc(since)}</p>
    <div class="hint"><b>To turn it off:</b> ${SUBSRC_SWITCH_LINK}. Off takes effect at once: playback stops reading stored tracks, a pass already running finishes its index but publishes none of the tracks it kept, and later passes keep none. What is already stored stays on disk until the size cap or the sweep removes it.</div>`,{id:"subsrcstore"});
}
function telemetryPanel(settings){
  return setCard(`${cardHead("Playback telemetry","Bounded, node-local playback measurements behind the Playback (7 days) card on System.")}
    <div class="setfields"><div><label for="telemetry-retain">Retain events</label>
        <select id="telemetry-retain" class="every" title="How long node-local playback measurements are kept">
          ${[[0,"Off"],[7,"7 days"],[14,"14 days"],[30,"30 days"],[60,"60 days"],[90,"90 days"]].map(([n,label])=>`<option value="${n}"${Number(settings.telemetry_retain_days)===n?' selected':''}>${label}</option>`).join("")}
        </select></div></div>
    <div class="hint">Off keeps the existing client log lines but writes and prunes no telemetry rows.</div>
    ${setCardFoot("saveTelemetry")}`);
}
async function saveTelemetry(btn){
  btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      telemetry_retain_days:Number(document.getElementById("telemetry-retain").value)}}));
    toast("Playback telemetry saved"); setCardSaved(btn);
  }catch(e){ toast(e.message||"Couldn't save"); btn.disabled=false; }
}
async function saveMaintenance(btn){
  btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      probe_retry_mins:Number(document.getElementById("job-probe").value),
      artwork_retry_mins:Number(document.getElementById("job-art").value),
      transcode_cleanup_mins:Number(document.getElementById("job-clean").value),
      scan_on_startup:document.getElementById("job-boot").checked}}));
    toast("Maintenance schedule saved"); setCardSaved(btn);
  }catch(e){ toast(e.message||"Couldn't save"); btn.disabled=false; }
}
async function savePrecache(btn){
  btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      cache_produce_mins:Number(document.getElementById("cache-produce").value),
      cache_max_gb:Number(document.getElementById("cache-gb").value)}}));
    toast("Pre-transcoding saved"); setCardSaved(btn);
  }catch(e){ toast(e.message||"Couldn't save"); btn.disabled=false; }
}
function dvProgressText(progress){
  if(!progress) return "No eligible files found";
  const active=Number(progress.queued||0)+Number(progress.running||0)+Number(progress.verified||0);
  const parts=[];
  if(active) parts.push(`${active} active`);
  if(progress.committed) parts.push(`${progress.committed} converted`);
  if(progress.failed) parts.push(`${progress.failed} failed`);
  if(!parts.length) parts.push(`${progress.eligible||0} eligible`);
  return parts.join(" · ");
}
function dvModeSelect(l,dv){
  const mode=(dv&&dv.library_modes&&dv.library_modes[String(l.id)])||"off";
  const unavailable=!(dv&&dv.capabilities&&dv.capabilities.available);
  const reason=unavailable?(dv&&dv.capabilities&&dv.capabilities.reason)||"dovi_tool or mkvmerge is unavailable":"";
  return `<div class="setfields" title="${esc(reason)}"><div><label for="dv-mode-${l.id}">Dolby Vision conversion</label>
    <select id="dv-mode-${l.id}" aria-label="Dolby Vision conversion mode for ${esc(l.name)}" aria-describedby="dv-progress-${l.id}" data-dv-tools-available="${unavailable?'false':'true'}" onchange="updateDvModeControls(${l.id})">
      ${[["off","Off"],["manual","Manual"],["auto","Automatic"]].map(([v,label])=>`<option value="${v}"${mode===v?' selected':''}${unavailable&&v!=="off"?' disabled':''}>${label}</option>`).join("")}
    </select></div>
    <div><label>&nbsp;</label><button class="ghost sm" id="dv-convert-${l.id}" aria-label="Convert Dolby Vision files in ${esc(l.name)} now" aria-describedby="dv-progress-${l.id}" onclick="convertDvLibrary(${l.id},this)"${unavailable||mode==="off"?' disabled':''}>Convert now</button></div>
    <div><label>&nbsp;</label><span class="muted" id="dv-progress-${l.id}" aria-live="polite" style="font-size:12px">${esc(unavailable?`Unavailable: ${reason}`:dvProgressText(dv.progress_by_library&&dv.progress_by_library[String(l.id)]))}</span></div></div>`;
}
function updateDvModeControls(id){
  const select=document.getElementById(`dv-mode-${id}`);
  if(!select) return;
  const unavailable=select.dataset.dvToolsAvailable!=="true";
  const convert=document.getElementById(`dv-convert-${id}`);
  if(convert) convert.disabled=unavailable||select.value==="off";
}
async function refreshDvConversions(){
  // Stamp before the request so a slow or failed read cannot stack another
  // conversion snapshot behind itself on the two-second settings tick.
  DV_SETTINGS_POLL_AT=Date.now()+DV_PROGRESS_POLL_MS;
  const snapshot=await api("/dv-conversions");
  SETTINGS_DATA.dvConversions=snapshot; SETTINGS_LOADED.add("dvConversions");
  return snapshot;
}
function paintDvConversionProgress(snapshot){
  const unavailable=!(snapshot&&snapshot.capabilities&&snapshot.capabilities.available);
  const reason=unavailable?(snapshot&&snapshot.capabilities&&snapshot.capabilities.reason)||"dovi_tool or mkvmerge is unavailable":"";
  for(const library of SETTINGS_DATA.libs||[]){
    const mount=document.getElementById(`dv-progress-${library.id}`);
    if(mount) mount.textContent=unavailable?`Unavailable: ${reason}`:dvProgressText(snapshot.progress_by_library&&snapshot.progress_by_library[String(library.id)]);
  }
  const recovery=document.getElementById("dv-recovery-guards");
  if(recovery) recovery.innerHTML=dvRecoveryGuardsHtml(snapshot);
}
function noteDvLibraryQueueResult(id,result){
  const queued=Math.max(0,Number(result&&result.queued||0));
  const snapshot=SETTINGS_DATA.dvConversions;
  if(!snapshot||!queued) return false;
  snapshot.progress=snapshot.progress||{};
  snapshot.progress.queued=Number(snapshot.progress.queued||0)+queued;
  snapshot.progress_by_library=snapshot.progress_by_library||{};
  const progress=snapshot.progress_by_library[String(id)]||{};
  progress.queued=Number(progress.queued||0)+queued;
  snapshot.progress_by_library[String(id)]=progress;
  // settingsTick owns the bounded ten-second reads. Make its next two-second
  // tick eligible; the first terminal snapshot turns polling off again.
  DV_SETTINGS_POLL_AT=0;
  return true;
}
async function convertDvLibrary(id,btn){
  btn.disabled=true;
  try{
    const result=await api(`/libraries/${id}/dv-conversions`,{method:"POST",body:{retry_failed:true}});
    noteDvLibraryQueueResult(id,result);
    const more=result.saturated?"; more eligible files may remain — run Convert now again":"";
    toast(`${result.queued||0} Dolby Vision file${Number(result.queued)===1?'':'s'} queued${more}`);
    renderSettings();
  }catch(e){ toast(e.message||"Couldn't queue Dolby Vision conversion"); }
  finally{ btn.disabled=false; }
}
async function saveDvDiskSettings(btn){
  btn.disabled=true;
  try{
    const saved=await api("/settings",{method:"PUT",body:{
      dv_disk_keep_original:document.getElementById("dv-keep-original").checked,
      dv_disk_convert_parallel:Number(document.getElementById("dv-parallel").value)}});
    cacheSettings(saved);
    const snapshot=SETTINGS_DATA.dvConversions;
    if(snapshot){
      snapshot.keep_original=saved.dv_disk_keep_original;
      snapshot.parallel=saved.dv_disk_convert_parallel;
    }
    toast("Dolby Vision conversion settings saved"); setCardSaved(btn);
  }catch(e){ toast(e.message||"Couldn't save Dolby Vision settings"); btn.disabled=false; }
}
function dvRecoveryGuardsHtml(dv){
  const guards=dv&&dv.recovery_guards||{}, summary=guards.summary||{};
  const pending=Number(summary.intent||0)+Number(summary.guard_removed||0);
  const orphaned=Math.max(0,Number(summary.orphaned||0));
  const orphans=Array.isArray(guards.orphans)?guards.orphans:[];
  // The server supplies these from one Store snapshot. Keep the renderer
  // fail-visible as well: a future projection regression must never hide a
  // concrete recovery record merely because its count disagrees.
  const visibleOrphaned=Math.max(orphaned,orphans.length);
  const orphanRows=orphans.map(guard=>`<li><b>${esc(guard.state||"unknown")}</b> · former source <code>${esc(guard.source_path||"unknown")}</code><br>
      <span class="muted">Recorded recovery path <code>${esc(guard.recovery_path||"unknown")}</code> · guard <code>${esc(guard.guard_id||"unknown")}</code></span></li>`).join("");
  const orphanList=visibleOrphaned?`<details open><summary>Review orphaned recovery records (${visibleOrphaned})</summary>
      <p class="hint">An orphan no longer belongs to a conversion row. Leave its recorded path alone while the recovery worker automatically verifies and retires it; deleting it manually can remove the last verified link.</p>
      ${orphanRows?`<ul>${orphanRows}</ul>`:`<div class="problem">The orphan count is non-zero, but this bounded snapshot returned no records.</div>`}
      ${guards.orphans_truncated?`<div class="muted">Showing ${orphans.length} of ${visibleOrphaned} orphaned records in this bounded snapshot.</div>`:""}</details>`
    :`<div class="hint">No orphaned recovery records.</div>`;
  return `<h3 class="section">Recovery guard lifecycle</h3>
    <div aria-live="polite"><b>${Number(summary.active||0)}</b> active guards · <b>${pending}</b> transitions pending · ${Number(summary.intent||0)} recording · ${Number(summary.guard_removed||0)} awaiting scratch cleanup · ${Number(summary.scratch_removed||0)} ready for ledger retirement</div>
    ${orphanList}`;
}
function dvDiskPanel(settings,dv){
  const capabilities=dv&&dv.capabilities;
  const reason=capabilities&&!capabilities.available?capabilities.reason:"";
  const pill=capabilities?(capabilities.available?`<span class="pill ok">tools available</span>`:`<span class="pill bad">conversion unavailable</span>`):"";
  return setCard(`${cardHead("Dolby Vision on disk","Profile 7 files are copied to a verified Profile 8.1 replacement before their public path changes. Each library's mode is set from its row in Libraries.",pill)}
    ${reason?`<div class="setwarn">⚠ <b>Conversion unavailable.</b> ${esc(reason)}</div>`:""}
    ${togRow("dv-keep-original","Keep the Profile 7 original as <code>.p7.orig</code>","Safest, and on by default.",settings&&settings.dv_disk_keep_original)}
    <div class="setfields">
      <label class="schedpair" for="dv-parallel">Parallel files on this node <select id="dv-parallel" class="every">${[1,2,3,4,5,6,7,8].map(n=>`<option value="${n}"${Number(settings&&settings.dv_disk_convert_parallel||1)===n?' selected':''}>${n}</option>`).join("")}</select></label>
    </div>
    <div class="hint">Each file is leased cluster-wide, while parallelism limits work on this node.</div>
    <div id="dv-recovery-guards">${dvRecoveryGuardsHtml(dv)}</div>
    <div class="setfoot"><button class="primary sm" disabled aria-label="Save Dolby Vision conversion settings" onclick="saveDvDiskSettings(this)">Save</button><span class="setstate">Saved</span></div>`);
}
function libRow(l,status,dv){
  const paths=(l.paths||[]).map(p=>`<span class="pathchip">${esc(p)}</span>`).join(" ")||'<span class="muted">—</span>';
  const open=LIB_DRAWER===l.id;
  const provider=l.kind!=="home"&&l.kind!=="books";
  return `<tr id="librow-${l.id}"${open?' class="setopen"':""}><td class="libname"><b>${esc(l.name)}</b></td><td data-label="Kind">${esc(l.anime?'anime':l.kind)}</td>
      <td data-label="Paths"><div class="paths">${paths}</div></td>
      <td class="muted" data-label="Status"><div id="st-${l.id}">${statusText(status[l.id],l.last_scan_at)}</div></td>
      <td class="rowactions"><div class="row" style="flex-wrap:wrap;justify-content:flex-end;gap:5px">
        <button class="ghost sm" onclick="scanLib(${l.id})">Scan</button>
        ${l.kind==="recordings"?"":`<button type="button" class="ghost sm" onclick="openAddLibraryFile(this)"
          data-library-id="${esc(l.id_text??l.id)}">Add File</button>`}
        <button class="ghost sm" onclick="refreshLib(${l.id})"${provider?"":' disabled title="This kind of library has no metadata provider"'} title="Re-fetch all metadata & artwork (incl. season posters)">Refresh art</button>
        <button class="ghost sm" aria-expanded="${open?"true":"false"}"${open?` aria-controls="libdrawer-${l.id}"`:""} onclick="openLibDrawer(${l.id})">Configure ${open?"⌃":"⌄"}</button></div></td></tr>${open?libDrawerHtml(l,dv):""}`;
}

function openAddLibraryFile(button){
  const id=button.dataset.libraryId;
  const library=SETTINGS_DATA?.libs?.find(l=>String(l.id_text??l.id)===id);
  if(!library) return;
  const url=`/libraries/${encodeURIComponent(id)}/files`;
  const roots=(library.paths||[]).map(path=>`<code>${esc(path)}</code>`).join(", ");
  const dialog=curationDialog("add-library-file","Add File",`
    <form>
      <p class="hint">Add one file to ${esc(library.name)} using its absolute path on the Cinema server.</p>
      <label>File path <input name="path" type="text" autocomplete="off" spellcheck="false"
        autocapitalize="off" required autofocus></label>
      ${roots?`<p class="hint">Library folders: ${roots}</p>`:""}
      <p data-file-status role="status"></p>
      <p data-file-error class="err" role="alert"></p>
      <div class="row" style="justify-content:flex-end">
        <a data-open-item hidden>Open item</a>
        <button type="submit" class="primary sm">Add File</button>
      </div>
    </form>`);
  const form=dialog.querySelector("form");
  const input=/** @type {HTMLInputElement} */(form.elements.namedItem("path"));
  const submit=/** @type {HTMLButtonElement} */(form.querySelector('button[type="submit"]'));
  const status=form.querySelector("[data-file-status]");
  const error=form.querySelector("[data-file-error]");
  const link=/** @type {HTMLAnchorElement} */(form.querySelector("[data-open-item]"));
  const controller=new AbortController();
  const signal=controller.signal;
  dialog.addEventListener("close",()=>controller.abort(),{once:true});
  let requestId="";
  form.addEventListener("submit",async event=>{
    event.preventDefault();
    if(submit.disabled) return;
    const path=input.value;
    if(!requestId&&!path.trim()){
      error.textContent="Enter the absolute path as the Cinema server sees it.";
      return;
    }
    submit.disabled=true;
    input.readOnly=true;
    status.textContent=requestId?"Checking scan…":"Adding file…";
    error.textContent="";
    const check=()=>api(`${url}/requests/${encodeURIComponent(requestId)}?wait_ms=5000`,{signal});
    try{
      let result=requestId?await check():await api(url,{method:"POST",body:{path},signal});
      for(let attempt=0;dialog.open&&result.status==="queued"&&attempt<12;attempt++){
        requestId=result.request_id;
        status.textContent="Waiting for Cinema to index the file…";
        await new Promise(resolve=>setTimeout(resolve,1000));
        if(!dialog.open) return;
        result=await check();
      }
      if(!dialog.open) return;
      if(result.status==="queued"){
        status.textContent="Cinema is still working. You can check again or follow the scan in Activity.";
        return;
      }
      requestId="";
      const file=result.files?.[0];
      if(file?.state!=="placed"){
        status.textContent="";
        error.textContent=file?.reason||(file?.state==="missing"
          ?"The file disappeared before Cinema could scan it.":"Cinema could not index this file.");
        return;
      }
      status.textContent="File added to the library.";
      if(result.item_id_text){
        link.href=`#/item/${encodeURIComponent(result.item_id_text)}`;
        link.hidden=false;
      }
      submit.hidden=true;
      settingsTick();
    }catch(e){
      if(!dialog.open) return;
      if(e.status===404||["scan_failed","cancelled","path_unreadable"].includes(e.code)){
        requestId="";
      }
      status.textContent="";
      error.textContent=e.message;
    }finally{
      const added=submit.hidden===true;
      input.readOnly=!!requestId||added;
      submit.disabled=added;
      submit.textContent=requestId?"Check status":"Add File";
    }
  });
}

function librariesPanel(libs,status,settings,dv){
  const rows=libs.map(l=>libRow(l,status,dv)).join("")||(LIB_DRAWER==="new"?"":`<tr><td colspan="5" class="muted">No libraries yet.</td></tr>`);
  const tools=`${libs.length?`<button class="ghost sm" onclick="scanAll()" title="Scan every library for new & changed files">Scan all</button>
        <button class="ghost sm" onclick="refreshAll()" title="Re-fetch metadata & artwork for every library">Refresh all art</button>`:""}
        <button class="sm" onclick="openLibDrawer('new')">+ Add library</button>`;
  const lastScan=libs.map(l=>l.last_scan_at||0).reduce((a,b)=>Math.max(a,b),0);
  const summary=libs.length
    ? `${libs.length} librar${libs.length===1?'y':'ies'}${lastScan?` · last scan ${esc(agoLabel(lastScan))}`:""}`
    : "What plurx scans, how often, and what it does with what it finds.";
  // Movies/TV need a TMDB key for artwork; without one the scan finds files but
  // downloads nothing. Surface that right here, where libraries are managed.
  // Home and Books libraries have no provider, so they don't want a key either.
  // Two different moments, and the useful thing to say differs between them.
  //
  // Before any library exists this is *advice*: set the key first and the very
  // first scan brings artwork down with it. After one exists it is a *repair
  // notice*: the scan already ran and found nothing to illustrate it with, so
  // the key alone won't fix what's on screen — a refresh has to follow.
  //
  // The old version only ever showed the second, which meant the one person
  // who could still act on the advice — someone setting the server up, on an
  // empty Libraries tab — was the only one who never saw it.
  const wantsProvider = l => !l.anime && l.kind!=="home" && l.kind!=="books";
  const noKey = settings && !settings.tmdb_configured;
  let warn = "";
  if(noKey && libs.some(wantsProvider)){
    warn = `<div class="setwarn">⚠ <b>No TMDB API key set.</b> Your Movies/TV libraries scan fine, but posters, overviews, and episode data won't download without one. <a href="#/settings/metadata">Add a free key in Metadata</a>, then come back and use <b>Refresh all art</b> — adding the key does not backfill what the earlier scans missed. (Anime uses AniList; Books and home-video libraries use no provider.)</div>`;
  } else if(noKey && !libs.some(wantsProvider)){
    warn = `<div class="setwarn">⚠ <b>Set up a metadata key before you add a Movies or TV library.</b> Without one the scan finds every file and downloads no posters, overviews or episode data — and adding the key afterwards doesn't backfill it, so you'd have to re-run a full refresh over the whole library. <a href="#/settings/metadata">Add a free TMDB key in Metadata</a> first; it takes a minute. (Anime, Books, and home-video libraries need no TMDB key.)</div>`;
  }
  return `${setHead("Libraries",summary,tools)}${warn}${LIB_DRAWER==="new"?libDrawerHtml(null,dv):""}
    <div class="card" style="padding:8px 10px 4px">
      <table><thead><tr><th>Name</th><th>Kind</th><th>Paths</th><th>Status</th><th></th></tr></thead>
      <tbody>${rows}</tbody></table>
    </div>${sourceReadersCard(settings)}${storageDomainsCard()}`;
}
// Source readers are admitted per exact library root. Each root defaults to two
// maintenance readers plus one protected live slot. Domain caps are optional.
function sourceReadersCard(settings){
  const s=settings||{};
  return setCard(cardHead("Background source readers","How many background reads of original media each library root may run at once.",'<span class="pill">'+esc(s.source_readers_per_root||2)+' per root</span>')+
    '<div class="setfields"><div><label for="source-readers-per-root">Background source readers per library root</label><input id="source-readers-per-root" type="number" min="1" max="16" value="'+esc(s.source_readers_per_root||2)+'"></div></div>'+
    '<p class="hint">Each library root admits this many maintenance reads across the cluster, with one additional slot reserved for live demand. Playback is separate. Root overrides appear below. Node counts are informational; mapped storage-domain caps are optional and unlimited unless explicitly set. Lowering a cap never stops a reader.</p>'+
    '<div id="source-readers-nodes"><button type="button" class="ghost sm" onclick="loadSourceReaders(this)">Load roots and domains</button></div>'+
    '<div id="source-readers-status" role="status"></div><div class="err" id="source-readers-error" role="alert"></div>'+
    setCardFoot("saveSourceReaders"),{id:"source-readers-card"});
}
function sourceReadersRows(settings,capacity,domainIds){
  const s=settings||{},c=capacity||{},overrides=s.source_readers_root_overrides||{},domainReaders=s.storage_domain_source_readers||{};
  const roots=(c.roots||[]).map(root=>({...root,root_id:String(root.root_id)}));
  for(const id of Object.keys(overrides))if(!roots.some(root=>root.root_id===id))roots.push({root_id:id,library_name:"Removed library root",root_path:"",maintenance:0,live:0});
  const rootRows=roots.sort((a,b)=>a.root_id.localeCompare(b.root_id)).map(root=>{
    const id=root.root_id,removed=root.library_name==="Removed library root"||!root.root_path,value=removed?"":overrides[id]??"",label=root.root_path?(root.library_name||"Library")+" · "+root.root_path:(root.library_name==="Removed library root"?"Removed library root · Source root":root.library_name||"Source root");
    return '<tr data-source-reader-root="'+esc(id)+'"'+(removed?' data-source-reader-removed="true"':'')+'><td>'+esc(label)+'</td><td>'+esc(root.maintenance??0)+' maintenance · '+esc(root.live??0)+' live</td><td><input type="number" min="1" max="16" placeholder="'+(removed?"Clears on save":"Use default")+'" aria-label="Background source readers on '+esc(label)+'" value="'+esc(value)+'"'+(removed?" disabled":"")+'></td></tr>';
  }).join("");
  const nodes=(c.nodes||[]).map(node=>'<tr><td>'+esc(node.node_id)+'</td><td>'+esc(node.maintenance??0)+' maintenance · '+esc(node.live??0)+' live · '+esc(node.playback??0)+' playback</td></tr>').join("");
  const domains=[...new Set([...(domainIds||[]),...Object.keys(domainReaders),...(c.domains||[]).map(d=>String(d.domain_id))])].sort();
  const domainRows=domains.map(id=>{
    const d=(c.domains||[]).find(row=>String(row.domain_id)===id)||{};
    return '<tr data-source-reader-domain="'+esc(id)+'"><td>'+esc(id)+'</td><td>'+esc(d.maintenance??0)+' maintenance · '+esc(d.live??0)+' live</td><td><input type="number" min="1" max="16" placeholder="Unlimited" aria-label="Aggregate background source readers on domain '+esc(id)+'" value="'+esc(domainReaders[id]??"")+'"></td></tr>';
  }).join("");
  return '<table><thead><tr><th>Library root</th><th>Readers now</th><th>Override</th></tr></thead><tbody>'+(rootRows||'<tr><td colspan="3" class="muted">No library roots are configured.</td></tr>')+'</tbody></table>'+
    '<table><thead><tr><th>Node (informational)</th><th>Readers now</th></tr></thead><tbody>'+(nodes||'<tr><td colspan="2" class="muted">No node is reading source media.</td></tr>')+'</tbody></table>'+
    (domains.length?'<table><thead><tr><th>Optional storage-domain aggregate cap</th><th>Readers now</th><th>Limit</th></tr></thead><tbody>'+domainRows+'</tbody></table>':"");
}
function sourceReadersEffect(capacity){
  const c=capacity||{},waiting=[];
  for(const root of c.roots||[])if(root.waiting_to_apply)waiting.push((root.library_name||"Root")+" "+(root.root_path||root.root_id)+" is running "+root.maintenance+" of "+root.readers);
  for(const d of c.domains||[])if(d.waiting_to_apply)waiting.push("domain "+d.domain_id+" is running "+d.maintenance+" of "+d.readers);
  return waiting.length?"Saved — "+waiting.join("; ")+"; applies as readers finish.":"Saved — in effect.";
}
async function loadSourceReaders(btn){
  const mount=document.getElementById("source-readers-nodes"),error=document.getElementById("source-readers-error");
  if(btn)btn.disabled=true;
  if(error)error.textContent="";
  try{
    const [summary,domains]=await Promise.all([api("/analysis/summary"),api("/cluster/work/storage-domains").catch(()=>({mappings:[]}))]);
    const ids=(domains.mappings||[]).map(m=>m.domain_id).filter(Boolean);
    if(mount)mount.innerHTML=sourceReadersRows(SETTINGS_DATA&&SETTINGS_DATA.settings,summary.source_capacity,ids);
  }catch(e){if(error)error.textContent=e.message;if(btn)btn.disabled=false;}
}
async function saveSourceReaders(btn){
  const error=document.getElementById("source-readers-error"),status=document.getElementById("source-readers-status");
  if(error)error.textContent="";
  if(btn)btn.disabled=true;
  const number=input=>input.value.trim()===""?null:Number(input.value);
  const body={source_readers_per_root:Number((/** @type {HTMLInputElement} */(document.getElementById("source-readers-per-root"))).value)};
  const roots=/** @type {NodeListOf<HTMLTableRowElement>} */(document.querySelectorAll("[data-source-reader-root]"));
  if(roots.length)body.source_readers_root_overrides=Object.fromEntries([...roots].map(row=>[row.dataset.sourceReaderRoot,row.dataset.sourceReaderRemoved==="true"?null:number(row.querySelector("input"))]));
  const domains=[...document.querySelectorAll("[data-source-reader-domain]")];
  if(domains.length)body.storage_domain_source_readers=Object.fromEntries(domains.map(row=>[(/** @type {HTMLElement} */(row)).dataset.sourceReaderDomain,number(row.querySelector("input"))]));
  try{
    cacheSettings(await api("/settings",{method:"PUT",body}));
    const summary=await api("/analysis/summary");
    const line=sourceReadersEffect(summary.source_capacity);
    if(status)status.textContent=line;
    setCardSaved(btn,"Saved");
    toast(line);
  }catch(e){if(error)error.textContent=e.message;if(btn)btn.disabled=false;}
}
// Shared storage budgets. Graduated from Developer on 2026-09-28 under Paul's
// Developer lifecycle: durable cluster work is deployed and its plan has no
// fleet receipt to wait for, so the editor lives beside the roots it names.
function storageDomainsCard(){
  return setCard(`${cardHead(settingsClusterEnabled()?"Shared storage budgets":"Storage budgets","Give mount paths on the same disk or NAS the same domain name.",'<span class="pill">optional aggregate cap above</span>')}
    <p class="hint">An unset domain has no aggregate cap. A library with multiple roots reserves each root before starting. Explicit domain caps add an optional aggregate limit. Library jobs also share provider concurrency. Maintenance requests are paced${settingsClusterEnabled()?" across nodes":" on this server"}: TMDB at most one dispatch per 100 ms, AniList one per 2.1 seconds, with shared server cooldowns.</p>
    <div id="storage-domain-roots"><button type="button" class="ghost" onclick="loadStorageDomains(this)">Load library roots</button></div>
    <p class="hint">Changes save at once and take effect as soon as nothing would lose its budget: library jobs on a changed root finish first, and readers on a domain a root is leaving finish first. Playback never has to stop.</p>
    <div id="storage-domain-status" role="status"></div>
    <div id="storage-domain-error" class="err" role="alert"></div>
    <button type="button" class="ghost" onclick="saveStorageDomains(this)">Save storage domains</button>`);
}
function storageDomainsStatus(data,libraries){
  const status=document.getElementById("storage-domain-status");if(!status)return;
  if(!data.saved&&!data.pending&&data.applied!==false&&!data.revision){
    status.textContent="Current storage domains are in effect.";
    return;
  }
  const revision=Number(data.revision||data.pending&&data.pending.revision||0);
  const pending=data.pending||((data.applied===false||data.state==="pending")?data:null);
  if(data.saved===true&&pending&&Number(pending.revision)>revision){
    status.textContent=`Your save (revision ${revision}) was superseded by a newer save (revision ${pending.revision}). Check the roots below and save again.`;
    return;
  }
  const state=pending?pending.state||data.state||"pending":data.state;
  let line="",toastText="";
  if(state==="superseded"){
    line=`Revision ${revision} was not applied: storage domains were changed from a node running an older version. Check the roots below and save again.`;
  }else if(state==="pending"||data.applied===false){
    const holders=data.waiting_on||pending.waiting_on||[];
    const identity=holder=>JSON.stringify([String(holder.work_id??""),String(holder.fence??"")]);
    const readers=new Map(),jobs=new Map(),stuckIdentities=new Set(),identities=new Set(),rowKeys=new Set(),rows=[];
    for(const holder of holders){
      const key=identity(holder);identities.add(key);
      if(holder.reason==="old_domain_reader"){
        const domain=String(holder.resource_key||"").replace(/^source_io:/,"")||"Shared default";
        const group=readers.get(domain)||new Set();group.add(key);readers.set(domain,group);
        if(holder.stuck)stuckIdentities.add(key);
      }else if(holder.reason==="library_job"){
        const library=(libraries||[]).find(row=>String(row.id)===String(holder.library_id));
        const name=library&&library.name||`Library ${holder.library_id}`;
        const group=jobs.get(name)||new Set();group.add(key);jobs.set(name,group);
      }
      const rowKey=JSON.stringify([key,holder.reason||"",holder.resource_key||"",holder.library_id??""]);
      if(!rowKeys.has(rowKey)){rowKeys.add(rowKey);rows.push(holder);}
    }
    const waiting=[];
    for(const [domain,group] of readers){const count=group.size;waiting.push(`Waiting on ${count} ${count===1?"reader":"readers"} on ${esc(domain)} to finish before it takes effect.`);}
    for(const [name,group] of jobs){const count=group.size;waiting.push(`Waiting on ${count} ${count===1?"library job":"library jobs"} in ${esc(name)} to finish before it takes effect.`);}
    const total=Number(data.waiting_total??pending.waiting_total??identities.size);
    line=`Saved (revision ${revision}). ${waiting.join(" ")}`;
    if(total>identities.size)line+=` Waiting on ${total} holders in total.`;
    if(stuckIdentities.size)line+=` ${stuckIdentities.size} of the readers ${stuckIdentities.size===1?"belongs":"belong"} to a process that is no longer running. They clear within a minute of their lease expiring (Activity → Source readers).`;
    line+=` Playback and jobs keep their current budgets until then.`;
    const kindLabels={job:"Background job",analysis:"Analysis",lease:"Library lease",offline:"Offline download",foreground:"Playback",pause:"Paused job"};
    const visibleRows=rows.slice(0,8).map(holder=>{
      const kind=kindLabels[holder.holder_kind]||"Reader";
      const id=String(holder.work_id||"").slice(0,8)||"unknown";
      const node=holder.node_id?` on ${esc(holder.node_id)}`:"";
      const label=holder.reason==="old_domain_reader"?String(holder.resource_key||"").replace(/^source_io:/,""):(libraries||[]).find(row=>String(row.id)===String(holder.library_id))?.name||`Library ${holder.library_id}`;
      return `<li>${kind} ${esc(id)}${node} · ${esc(label)}</li>`;
    }).join("");
    status.innerHTML=`<p>${line}</p>${visibleRows?`<ul>${visibleRows}</ul>`:""}`;
    toastText="Storage domains saved — takes effect when current work finishes";
    if(data.saved===true)toast(toastText);
    return;
  }else{
    line=`Saved and in effect (revision ${revision}).`;
    toastText="Storage domains saved and in effect";
  }
  status.textContent=line;
  if(data.saved===true)toast(toastText);
}
async function loadStorageDomains(btn){
  const roots=document.getElementById("storage-domain-roots"),error=document.getElementById("storage-domain-error");
  if(roots&&roots.dataset.loaded==="true"&&roots.dataset.edited==="true"){
    if(roots.dataset.reloadRequired!=="true"){
      if(error)error.textContent="Roots have unsaved edits. Save them before loading again.";
      return;
    }
    if(!confirm("The server rejected a root as stale. Reload current roots and discard these unsaved edits?"))return;
    roots.dataset.edited="false";roots.dataset.reloadRequired="false";
  }
  const generation=Number(roots&&roots.dataset.editGeneration||0);
  btn.disabled=true;
  if(error)error.textContent="";
  try{
    const data=await api("/cluster/work/storage-domains");
    if(!roots)return;
    if(Number(roots.dataset.editGeneration||0)!==generation){
      btn.disabled=false;
      const status=document.getElementById("storage-domain-status");
      if(status)status.textContent="Roots changed while this response was pending. The current values were kept; load again if you still need a refresh.";
      return;
    }
    const pending=data.pending&&data.pending.state==="pending"?data.pending:null;
    const values=pending?pending.mappings:data.mappings||[];
    roots.innerHTML=(data.libraries||[]).flatMap(library=>(library.paths||[]).map(root=>{
      const applied=(data.mappings||[]).find(row=>String(row.library_id)===String(library.id)&&row.root_path===root);
      const mapping=(values||[]).find(row=>String(row.library_id)===String(library.id)&&row.root_path===root);
      const desired=mapping?mapping.domain_id:"",old=applied?applied.domain_id:"";
      const changed=pending&&desired!==old;
      const now=old||"Shared default";
      return `<label class="field">${esc(library.name)} · ${esc(root)}<input class="storage-domain-input" data-library="${esc(String(library.id))}" data-root="${esc(root)}" maxlength="64" value="${esc(desired)}" placeholder="Shared default" oninput="const roots=this.closest('#storage-domain-roots');roots.dataset.edited='true';roots.dataset.editGeneration=String(Number(roots.dataset.editGeneration||0)+1)">${changed?` <span class="pill">pending · now ${esc(now)}</span>`:""}</label>`;
    })).join("")||'<p class="hint">No library roots configured.</p>';
    roots.innerHTML+=`<button type="button" class="ghost sm" onclick="loadStorageDomains(this)">Reload library roots</button>`;
    roots.dataset.loaded="true";roots.dataset.edited="false";roots.dataset.reloadRequired="false";roots.dataset.editGeneration=String(generation+1);
    roots.dataset.libraries=JSON.stringify(data.libraries||[]);
    storageDomainsStatus({...data,...(data.pending||{}),pending:data.pending},data.libraries||[]);
  }catch(e){if(error)error.textContent=e.message||String(e);btn.disabled=false;}
}
async function saveStorageDomains(btn){
  const roots=document.getElementById("storage-domain-roots"),error=document.getElementById("storage-domain-error");
  if(error)error.textContent="";
  if(!roots||roots.dataset.loaded!=="true"){if(error)error.textContent="Load library roots before saving.";return;}
  const generation=Number(roots.dataset.editGeneration||0);
  const mappings=Array.from(roots.querySelectorAll(".storage-domain-input")).map(element=>{const input=/** @type {HTMLInputElement} */(element);return {library_id:Number(input.dataset.library),root_path:input.dataset.root,domain_id:input.value.trim()};}).filter(row=>row.domain_id);
  btn.disabled=true;
  try{const result=await api("/cluster/work/storage-domains",{method:"PUT",body:mappings});const unchanged=Number(roots.dataset.editGeneration||0)===generation;roots.dataset.edited=unchanged?"false":"true";roots.dataset.reloadRequired="false";let libraries=[];try{libraries=JSON.parse(roots.dataset.libraries||"[]");}catch(parseError){void parseError;}storageDomainsStatus(result,libraries);if(!unchanged){const status=document.getElementById("storage-domain-status");if(status)status.innerHTML+=`<p>The response is for the submitted values. Newer edits remain unsaved.</p>`;}}
  catch(e){if(error)error.textContent=e.message||String(e);if(e&&e.status===400)roots.dataset.reloadRequired="true";}
  finally{btn.disabled=false;}
}
// Which row has its drawer open: a library id, "new" for the add form, or
// null. One at a time. Module state, so a status tick cannot shut it; reset
// on every section paint so it never reopens on a later visit.
let LIB_DRAWER=null;
function openLibDrawer(id){
  LIB_DRAWER=(LIB_DRAWER===id)?null:id;
  renderSettings();
  const first=document.querySelector(".setdrawer input"); if(first) first.focus();
}
function libKindSelect(id,sel){
  return `<select id="${id}">${[["movies","Movies"],["shows","TV Shows"],["anime","Anime"],["books","Books &amp; audiobooks"],["home","Home videos &amp; photos"],["recordings","Recordings"]]
    .map(([v,label])=>`<option value="${v}"${sel===v?" selected":""}>${label}</option>`).join("")}</select>`;
}
// The drawer holds everything that configures one library: its identity, its
// schedule, and its Dolby Vision mode. Empty, it is the add form. It is a
// table row so the phone layout reflows it under its parent like any other.
function libDrawerHtml(l,dv){
  const id=l?l.id:"new", sel=l?(l.anime?"anime":l.kind):"movies";
  const identity=`<div class="setfields">
      <div><label for="eln-${id}">Name</label><input id="eln-${id}" value="${esc(l?l.name:"")}" placeholder="Name" style="min-width:180px"></div>
      <div><label for="elk-${id}">Kind</label>${libKindSelect(`elk-${id}`,sel)}</div>
      <div style="flex:1 1 320px"><label for="elp-${id}">Paths <span class="muted">(comma-separated, as the server process sees them)</span></label><input id="elp-${id}" value="${esc(l?(l.paths||[]).join(", "):"")}" placeholder="/media/movies, /media/more" style="min-width:100%"></div>
    </div>`;
  const body=l
    ? `${identity}<div class="setfields">${libScheduleFields(l)}</div>${dvModeSelect(l,dv)}
       <div class="err" id="ele-${id}"></div>
       <div class="setfoot"><button class="sm" onclick="saveLibDrawer(${l.id},this)">Save library</button>
         <button class="ghost sm" onclick="openLibDrawer(null)">Cancel</button>
         <button class="danger sm" onclick="delLib(${l.id})">Delete library…</button></div>`
    : `${identity}<div class="hint">Running in Docker, a path is the one inside the container (e.g. <code>/media/movies</code>), which must be mounted in your compose file. The first scan starts as soon as the library is added.</div>
       <div class="err" id="lerr"></div>
       <div class="setfoot"><button class="sm" onclick="addLib(this)">Add &amp; scan</button>
         <button class="ghost sm" onclick="openLibDrawer(null)">Cancel</button></div>`;
  return l
    ? `<tr class="setdrawer" id="libdrawer-${id}"><td colspan="5">${body}</td></tr>`
    : `<div class="card setdrawer" id="libdrawer-new" style="margin-bottom:14px"><h2 class="section" style="margin:0 0 6px;padding:0;border:0">Add library</h2>${body}</div>`;
}
let KEY_NEEDS_BACKFILL=null;
function keyBackfillHtml(libs){
  if(!KEY_NEEDS_BACKFILL || !libs.length) return "";
  return `<div class="setwarn">⚠ <b>${esc(KEY_NEEDS_BACKFILL)} key saved — but it won't fill in what's already scanned.</b>
    Everything in your ${libs.length} librar${libs.length===1?'y':'ies'} was matched before the key existed, so posters and overviews stay blank until they're re-fetched. This runs in the background and can take a while on a big library.
    <div style="margin-top:8px"><button class="ghost sm" onclick="backfillFromKey()">Refresh all art now</button>
    <button class="ghost sm" onclick="KEY_NEEDS_BACKFILL=null;renderSettings()">Not now</button></div></div>`;
}
async function backfillFromKey(){
  KEY_NEEDS_BACKFILL=null;
  const libs=(SETTINGS_DATA&&SETTINGS_DATA.libs)||[];
  await Promise.all(libs.map(l=>api(`/libraries/${l.id}/refresh`,{method:"POST"}).catch(()=>{})));
  toast("Refreshing metadata & artwork for every library…");
  setSettingsTab("libraries");
  setTimeout(settingsTick,400);
}
function metadataPanel(settings,readiness){
  const libs=(SETTINGS_DATA&&SETTINGS_DATA.libs)||[];
  const keyCard=(id,title,sub,configured,value,link,saveFn,errId)=>setCard(`${cardHead(title,sub,`<span class="pill ${configured?"ok":"bad"}">${configured?"configured":"not set"}</span>`)}
      <div class="setfields">
        <div style="flex:1 1 320px"><label for="${id}">API key${configured?` <span class="muted">— click to reveal, or type a new key to replace it</span>`:` <span class="muted">— free from ${link}</span>`}</label>
          <input id="${id}" name="${id}-api-key" placeholder="${esc(title)} API key" type="password" autocomplete="new-password" value="${esc(value||'')}" onfocus="this.type='text'" onblur="this.type='password'" style="min-width:100%"></div>
        <div class="err" id="${errId}"></div>
      </div>
      ${setCardFoot(saveFn)}`);
  return `${setHead("Metadata","Metadata providers, classification and search.")}
    <div id="metadata-libraries">${keyBackfillHtml(libs)}</div>
    ${keyCard("tk","TMDB","Posters, overviews and episode data for Movies and TV.",settings.tmdb_configured,settings.tmdb_api_key,`<a href="https://www.themoviedb.org/settings/api" target="_blank" rel="noopener">themoviedb.org</a>`,"saveTmdb","terr")}
    ${keyCard("ok","OMDb","Rotten Tomatoes, Metacritic and IMDb ratings on the item page — TMDB doesn't carry these.",settings.omdb_configured,settings.omdb_api_key,`<a href="https://www.omdbapi.com/apikey.aspx" target="_blank" rel="noopener">omdbapi.com</a>`,"saveOmdb","oerr")}
    <div class="card">${cardHead("Providers with no key","Anime uses AniList. Books and home-video libraries use no provider.")}</div>${searchSettingsCard(readiness)}`;
}
// The section for services plurx talks to. Trakt is a two-way sync, Curator a
// calendar seam; both are the opposite direction of the Metadata providers,
// which is why they no longer share a page with them.
function integrationsPanel(settings,trakt){
  return `${setHead("Integrations","Other services plurx talks to.")}${accessTokensCard()}${traktCardHtml(trakt)}${monarrCardHtml()}${jellyfinCompatibilityCard(settings,SETTINGS_DATA.developerReadiness)}`;
}

// ---- Access tokens -----------------------------------------------------------
// Every credential that can call the Cinema API on someone's behalf, in one
// card: personal access tokens, API keys, app connections, node join tokens and
// sign-ins. The Integrations section keeps this mount across its repaints
// (SETTINGS_KEPT_MOUNTS), so the section draws only a stable shell; the card
// fills itself from GET /access-tokens and repaints its own parts from
// ACCESS_TOKENS. A secret lives in that state only while its panel is open,
// and a fresh visit to the section starts over without it.
const TOK_KINDS={
  access:{label:"Personal access tokens",one:"Personal access token",blurb:"Act as the account that made them, with everything it may do."},
  key:{label:"API keys",one:"API key",blurb:"For another application. Limited to the permissions ticked."},
  app:{label:"App connections",one:"App connection",blurb:"Applications that sign people in with their Cinema account."},
  join:{label:"Node join tokens",one:"Node join token",blurb:"Admit one new node to this cluster. Single use."},
  signin:{label:"Sign-ins",one:"Sign-in",blurb:"Issued when someone signs in on a device. Listed so they can be revoked."},
};
const TOK_ORDER=["access","key","app","join","signin"];
const TOK_TYPES=[
  ["access","Personal access token","Acts as you, with everything your account may do: the whole API for an admin. For development sessions, scripts and the <code>plurxd</code> command line."],
  ["key","API key","For another application such as Curator. It can do only what you tick and can never act as a person."],
  ["app","App connection","Lets an application sign people in with their Cinema account. Used by Curator household requests."],
  ["join","Node join token","Admits one new node to this cluster. Works once and lasts minutes."],
];
// [scope, row label, permission, what it allows, ticked on a new key]
const TOK_SCOPES=[
  ["scan:trigger","Trigger scans","Trigger library scans","tell Cinema a file has landed",true],
  ["status:read","Read scan status","Read scan status","the progress of any scan request",true],
  ["playback:read","Read playback devices","Read playback devices","what every account's devices can play",false],
];
// Values are days, "date" or "never".
const TOK_EXPIRY={
  access:[["1","After 1 day"],["7","After 7 days"],["30","After 30 days"],["90","After 90 days"],["date","On a date…"],["never","Never"]],
  key:[["never","Never"],["30","After 30 days"],["90","After 90 days"],["365","After 1 year"],["date","On a date…"]],
};
const TOK_VIA={jellyfin:"Jellyfin compatibility",playback_handoff:"Open in Player"};
function tokFresh(){
  return {data:null,rows:[],filter:"all",query:"",open:null,confirm:null,edit:null,panel:"",secret:null,seq:0};
}
let ACCESS_TOKENS=tokFresh();
// A just-made secret is bearer material: drop it on the same exits that drop a
// minted join token (leaving Settings, switching section, a reset), so it
// lives only while its panel is on screen.
function forgetAccessTokenSecret(){
  ACCESS_TOKENS.secret=null;
  if(ACCESS_TOKENS.panel==="secret") ACCESS_TOKENS.panel="";
}
function accessTokensCard(){
  const generate=`<button class="primary sm" data-generate-open disabled>Generate token</button>`;
  return `<section class="card tok-card" id="cinema-api-tokens" data-state="loading" onclick="tokClick(event)" oninput="tokInput(event)" onchange="tokChange(event)">${cardHead("Access tokens","Everything that can call the Cinema API on someone's behalf. Secrets are shown once, when they are made; after that only a fingerprint is kept.",generate)}<div data-panel-slot></div><div data-tok-body><div class="empty">Loading access tokens…</div></div></section>`;
}
// Called after every Integrations paint. A kept card (ready, or showing its
// error) is left exactly as it was; only a freshly drawn shell loads.
function accessTokensMount(){
  const mount=tokMount();
  if(!mount||mount.dataset.state!=="loading") return;
  const seq=ACCESS_TOKENS.seq;
  ACCESS_TOKENS=tokFresh(); ACCESS_TOKENS.seq=seq;
  return tokLoad();
}
function tokMount(){ return document.getElementById("cinema-api-tokens"); }
function tokEl(id){ return /** @type {HTMLInputElement|null} */(document.getElementById(id)); }
async function tokLoad(){
  const generation=PAGE_RENDER_GENERATION, seq=++ACCESS_TOKENS.seq;
  try{
    const data=await api("/access-tokens");
    if(seq!==ACCESS_TOKENS.seq||!settingsCurrent(generation,"integrations")) return;
    const mount=tokMount(); if(!mount) return;
    ACCESS_TOKENS.data=data; ACCESS_TOKENS.rows=tokRows(data);
    const kinds=new Set(ACCESS_TOKENS.rows.map(r=>r.kind));
    if(ACCESS_TOKENS.filter!=="all"&&!kinds.has(ACCESS_TOKENS.filter)) ACCESS_TOKENS.filter="all";
    if(ACCESS_TOKENS.open&&!tokRow(ACCESS_TOKENS.open)){ ACCESS_TOKENS.open=ACCESS_TOKENS.confirm=ACCESS_TOKENS.edit=null; }
    mount.dataset.state="ready";
    tokPaintList(); tokPaintPanel();
  }catch(error){
    if(error&&error.status===401) return;
    if(seq!==ACCESS_TOKENS.seq||!settingsCurrent(generation,"integrations")) return;
    const mount=tokMount(); if(!mount) return;
    const message=error&&error.message||"request failed";
    if(ACCESS_TOKENS.data){ toast(`Access tokens could not be refreshed: ${message}`); return; }
    mount.dataset.state="error";
    const body=mount.querySelector("[data-tok-body]");
    if(body) body.innerHTML=`<div class="empty">Access tokens are unavailable: ${esc(message)}<div style="margin-top:12px"><button class="ghost sm" data-retry>Retry</button></div></div>`;
  }
}
// ---- the rows ----------------------------------------------------------------
function tokDate(at){ return new Date(at*1000).toLocaleDateString("en-GB",{day:"numeric",month:"short",year:"numeric"}); }
function tokDay(at,now){
  const same=new Date(at*1000).getFullYear()===new Date(now*1000).getFullYear();
  return new Date(at*1000).toLocaleDateString("en-GB",same?{day:"numeric",month:"short"}:{day:"numeric",month:"short",year:"numeric"});
}
function tokAgo(at,now){
  if(at==null) return "Not used yet";
  const s=Math.max(0,now-at);
  if(s<90) return "just now";
  if(s<3600) return `${Math.round(s/60)} min ago`;
  if(s<86400) return `${Math.round(s/3600)} h ago`;
  if(s<172800) return "yesterday";
  if(s<30*86400) return `${Math.floor(s/86400)} days ago`;
  return tokDate(at);
}
function tokMade(at,now){ return now-at<86400?tokAgo(at,now):tokDate(at); }
function tokUntil(at,now){
  const s=at-now;
  if(s<3600) return `in ${Math.max(1,Math.round(s/60))} min`;
  if(s<86400){ const h=Math.floor(s/3600),m=Math.round(s%3600/60); return m?`in ${h} h ${m} min`:`in ${h} h`; }
  if(s<172800) return "tomorrow";
  return `in ${Math.round(s/86400)} days`;
}
// When a dated credential ends: "Never", "in 41 days", or "Expired 2 Dec".
function tokEnd(at,now,expired,warnWithin){
  if(at==null) return {expires:"Never",expiresAt:""};
  if(expired||at<=now) return {expires:`Expired ${tokDay(at,now)}`,expiresAt:tokDate(at),state:"expired"};
  return {expires:tokUntil(at,now),expiresAt:tokDate(at),tone:at-now<warnWithin?"warn":""};
}
function tokDays(n){ return `${n} day${n===1?"":"s"}`; }
function tokSignInEnd(s,now,idle){
  const fixed=s.expires_at!=null, end=s.ends_at??s.expires_at??null;
  if(s.expired) return {state:"expired",expiresAt:end!=null?tokDate(end):"",
    expires:fixed?`Expired ${tokDay(end,now)}`:idle?`Signed out · unused ${tokDays(idle)}`:"Signed out"};
  if(fixed) return {expires:tokUntil(end,now),expiresAt:tokDate(end)};
  if(idle) return {expires:`${tokDays(idle)} after last use`,expiresAt:""};
  if(end!=null) return {expires:tokUntil(end,now),expiresAt:tokDate(end)};
  return {expires:"Never",expiresAt:""};
}
const tokRole=admin=>admin?"admin":"user";
function tokRows(d){
  const now=d.now, me=ME&&ME.id, idle=d.sign_in_idle_days??null, rows=[];
  for(const t of d.personal_access_tokens||[]) rows.push({id:`access:${t.fingerprint}`,kind:"access",raw:t,name:t.name,fp:t.fingerprint,
    access:`${t.username} · ${tokRole(t.is_admin)}`,created:tokMade(t.created_at,now),by:t.username,used:tokAgo(t.last_used_at,now),
    own:t.user_id===me,...tokEnd(t.expires_at,now,t.expired,172800)});
  for(const k of d.api_keys||[]){
    const end=tokEnd(k.expires_at,now,false,172800);
    rows.push({id:`key:${k.id}`,kind:"key",raw:k,name:k.name,fp:String(k.id),
      access:(k.scopes||[]).map(s=>(TOK_SCOPES.find(row=>row[0]===s)||[s,s])[1]).join(" · "),scopes:k.scopes||[],
      created:tokMade(k.created_at,now),used:tokAgo(k.last_used_at,now),...end,state:end.state||(k.disabled?"disabled":undefined)});
  }
  for(const c of d.app_connections||[]) rows.push({id:`app:${c.id}`,kind:"app",raw:c,name:c.name,fp:c.id,
    access:"Sign-in for household requests",redirect:c.redirect,used:`${c.people} ${c.people===1?"person":"people"} connected`,expires:"Never",expiresAt:""});
  for(const j of d.join_tokens||[]){
    const made=Math.floor((j.created_at_ms??j.created_at)/1000), ends=Math.floor((j.expires_at_ms??j.expires_at)/1000);
    const role=j.role==="learner"?"learner":"voter";
    rows.push({id:`join:${j.fingerprint}`,kind:"join",raw:j,name:`${role==="learner"?"Learner":"Voter"} · node ${j.raft_id}`,fp:j.fingerprint,
      access:`Join this cluster as a ${role}`,created:tokMade(made,now),used:"Not used yet",...tokEnd(ends,now,false,900)});
  }
  for(const s of d.sign_ins||[]){
    const handoff=s.kind==="playback_handoff";
    rows.push({id:`signin:${s.user_id}:${s.fingerprint}`,kind:"signin",raw:s,name:handoff?"Playback handoff":s.device||"Unknown device",fp:s.fingerprint,
      access:`${s.username} · ${handoff?"one file":tokRole(s.is_admin)}`,via:TOK_VIA[s.kind]||"",created:tokMade(s.created_at,now),
      used:tokAgo(s.last_seen_at,now),here:!!s.current,...tokSignInEnd(s,now,idle)});
  }
  return rows;
}
function tokRow(id){ return ACCESS_TOKENS.rows.find(r=>r.id===id)||null; }
// ---- the list ----------------------------------------------------------------
function tokStatePill(r){
  return r.state==="expired"?`<span class="pill warn">expired</span>`:r.state==="disabled"?`<span class="pill">disabled</span>`:r.here?`<span class="pill ok">this browser</span>`:"";
}
function tokActions(r){
  const id=esc(r.id);
  if(r.kind==="signin") return r.here?`<button class="ghost sm" data-signout>Sign out</button>`:`<button class="danger sm" data-revoke="${id}">Revoke</button>`;
  if(r.state==="expired") return `<button class="ghost sm" data-remove="${id}">Remove</button>`;
  return `<button class="ghost sm" data-open="${id}">Manage</button>`;
}
// What may be changed: everything for your own token, key or connection;
// another account's personal token can only be revoked.
function tokCan(r){
  const mine=r.kind!=="access"||r.own;
  return {rename:mine&&["access","key","app"].includes(r.kind),expiry:mine&&["access","key"].includes(r.kind),
    scopes:r.kind==="key",toggle:r.kind==="key",replace:mine&&["access","key","app"].includes(r.kind)};
}
function tokScopeBoxes(prefix,ticked){
  return `<fieldset class="tok-scopes"><legend>Permissions</legend>${TOK_SCOPES.map(([scope,,label,note],i)=>
    `<label class="chk"><input type="checkbox" id="${prefix}-${i}" value="${scope}"${ticked(scope)?" checked":""}><span>${label}<small><code>${scope}</code> · ${note}</small></span></label>`).join("")}</fieldset>`;
}
function tokSel(id,label,options,value,extra){
  return `<div><label for="${id}">${label}</label><select id="${id}">${options.map(([v,text])=>`<option value="${v}"${v===value?" selected":""}>${esc(text)}</option>`).join("")}</select>${extra||""}</div>`;
}
function tokExpirySel(id,label,kind,value,date){
  return tokSel(id,label,TOK_EXPIRY[kind],value,`<input type="date" id="${id}-date" aria-label="End date" value="${esc(date||"")}"${value==="date"?"":" hidden"}>`);
}
function tokTxt(id,label,value,placeholder,wide){
  return `<div${wide?' class="tok-wide"':""}><label for="${id}">${label}</label><input id="${id}" value="${esc(value||"")}" placeholder="${esc(placeholder||"")}" autocomplete="off"></div>`;
}
function tokIsoDate(at){
  const d=new Date(at*1000);
  return `${d.getFullYear()}-${String(d.getMonth()+1).padStart(2,"0")}-${String(d.getDate()).padStart(2,"0")}`;
}
function tokEditor(r,edit){
  const raw=r.raw, foot=label=>`<div class="err" id="tk-ed-err" role="alert"></div><div class="row tok-tools"><button class="primary sm" data-save="${edit}">${label}</button><button class="ghost sm" data-edit-cancel>Cancel</button></div>`;
  if(edit==="rename") return `<div class="setfields tok-edit">${tokTxt("tk-ed-name","Name",r.name,"",true)}</div>${foot("Save name")}`;
  if(edit==="expiry"){
    const at=raw.expires_at;
    // Making a token last longer is as good as minting it again, so the
    // server asks for the password then; shortening needs none.
    const password=r.kind==="access"&&at!=null?`<div><label for="tk-ed-pw">Your password</label><input id="tk-ed-pw" type="password" autocomplete="current-password"><div class="hint">Needed only to make it last longer.</div></div>`:"";
    return `<div class="setfields tok-edit">${tokExpirySel("tk-ed-exp","Expires",r.kind,at==null?"never":"date",at==null?"":tokIsoDate(at))}${password}</div>${foot("Save expiry")}`;
  }
  if(edit==="scopes") return `${tokScopeBoxes("tk-ed-scope",scope=>(r.scopes||[]).includes(scope))}${foot("Save permissions")}`;
  const noun=TOK_KINDS[r.kind].one.toLowerCase();
  const password=r.kind==="access"?`<div class="setfields"><div><label for="tk-ed-pw">Your password</label><input id="tk-ed-pw" type="password" autocomplete="current-password"></div></div>`:"";
  return `<div class="tok-confirm" role="alertdialog"><b>Replace the secret of “${esc(r.name)}”?</b><span>Cinema issues a new secret and the old one stops working on its next request. Update everything that uses this ${noun}.</span>${password}<div class="err" id="tk-ed-err" role="alert"></div><span class="row"><button class="primary sm" data-save="replace">Replace secret</button><button class="ghost sm" data-edit-cancel>Keep it</button></span></div>`;
}
function tokDrawer(r,confirm,edit){
  const facts=[["Type",TOK_KINDS[r.kind].one+(r.via?` · ${esc(r.via)}`:"")],
    [r.kind==="key"?"Key ID":r.kind==="app"?"Client":"Fingerprint",`<code>${esc(r.fp)}</code>`],
    r.created?["Created",`${esc(r.created)}${r.by?` by ${esc(r.by)}`:""}`]:null,
    [r.kind==="app"?"In use":"Last used",esc(r.used)],
    r.scopes?["Permissions",r.scopes.map(s=>`<code>${esc(s)}</code>`).join(" ")]:r.redirect?["Redirect",`<code>${esc(r.redirect)}</code>`]:["Acts as",esc(r.access)],
    ["Expires",esc(r.expiresAt&&r.expires!=="Never"?`${r.expiresAt} (${r.expires})`:r.expires)]].filter(Boolean);
  const kv=`<div class="tok-kv">${facts.map(([k,v])=>`<span>${k}</span><span>${v}</span>`).join("")}</div>`;
  const noun=TOK_KINDS[r.kind].one.toLowerCase(), id=esc(r.id), can=tokCan(r);
  const tools=confirm?`<div class="tok-confirm" role="alertdialog"><b>Revoke “${esc(r.name)}”?</b><span>Anything using this ${noun} stops working on its next request. This cannot be undone.</span><div class="err" id="tk-ed-err" role="alert"></div><span class="row"><button class="danger sm" data-confirm-revoke="${id}">Revoke ${noun}</button><button class="ghost sm" data-keep>Keep it</button></span></div>`
    :edit?tokEditor(r,edit)
    :`<div class="row tok-tools">${can.rename?`<button class="ghost sm" data-edit="rename">Rename</button>`:""}${can.expiry?`<button class="ghost sm" data-edit="expiry">Change expiry</button>`:""}${can.scopes?`<button class="ghost sm" data-edit="scopes">Edit permissions</button>`:""}${can.toggle?`<button class="ghost sm" data-toggle="${id}">${r.state==="disabled"?"Enable":"Disable"}</button>`:""}${can.replace?`<button class="ghost sm" data-edit="replace" title="Issues a new secret and ends the old one">Replace secret</button>`:""}<button class="danger sm" data-revoke="${id}">Revoke</button></div>`;
  return `<tr class="setdrawer" data-kind="${r.kind}" data-drawer="${id}"><td colspan="5">${kv}${tools}</td></tr>`;
}
function tokRowHtml(r){
  const s=ACCESS_TOKENS, open=s.open===r.id;
  return `<tr class="tok-row${open?" setopen":""}${r.state?" tok-dim":""}" data-kind="${r.kind}" data-row="${esc(r.id)}">
    <td class="tok-name" data-label="Name"><b>${esc(r.name)}</b> ${tokStatePill(r)}${r.via?`<small>${esc(r.via)}</small>`:""}</td>
    <td data-label="Access">${esc(r.access)}</td>
    <td class="muted" data-label="Last used">${esc(r.used)}</td>
    <td class="${r.tone==="warn"?"tok-warn":"muted"}" data-label="Expires">${esc(r.expires)}</td>
    <td class="rowactions"><div class="row" style="justify-content:flex-end">${tokActions(r)}</div></td></tr>${open?tokDrawer(r,s.confirm===r.id,s.edit):""}`;
}
function tokMatches(r,query){
  if(!query) return true;
  return [r.name,r.access,r.via,r.fp,r.used,r.expires].some(v=>String(v||"").toLowerCase().includes(query));
}
function tokFilterHtml(){
  const s=ACCESS_TOKENS, rows=s.rows, count=k=>rows.filter(r=>r.kind===k).length;
  const chip=(k,label,n)=>`<button class="tok-chip${s.filter===k?" on":""}" data-filter="${k}" aria-pressed="${s.filter===k}">${label} <span>${n}</span></button>`;
  return `<div class="tok-filter" role="group" aria-label="Show">${chip("all","All",rows.length)}${TOK_ORDER.filter(k=>count(k)).map(k=>chip(k,TOK_KINDS[k].label,count(k))).join("")}<input class="tok-search" type="search" data-tok-search value="${esc(s.query)}" placeholder="Find by name, account or fingerprint" aria-label="Find a token"></div>`;
}
function tokTableHtml(){
  const s=ACCESS_TOKENS, active=s.filter, query=s.query.trim().toLowerCase();
  const body=TOK_ORDER.map(k=>{
    const list=s.rows.filter(r=>r.kind===k&&(active==="all"||active===k)&&tokMatches(r,query));
    if(!list.length) return "";
    if(k==="signin"&&active==="all"&&!query&&list.length>1){
      const accounts=new Set(list.map(r=>r.raw.user_id)).size, here=list.some(r=>r.here);
      return `<tr class="tok-group tok-fold" data-kind="${k}"><td colspan="5"><div><b>${TOK_KINDS[k].label}</b><em>${list.length}</em><span>${list.length} devices signed in across ${accounts} account${accounts===1?"":"s"}${here?", including this browser":""}.</span> <button class="ghost sm" data-filter-go="signin">Show them</button></div></td></tr>`;
    }
    return `<tr class="tok-group" data-kind="${k}"><td colspan="5"><div><b>${TOK_KINDS[k].label}</b><em>${list.length}</em><span>${TOK_KINDS[k].blurb}</span></div></td></tr>${list.map(tokRowHtml).join("")}`;
  }).join("")||`<tr><td colspan="5" class="muted">Nothing matches “${esc(s.query.trim())}”.</td></tr>`;
  const idle=s.data&&s.data.sign_in_idle_days;
  const foot=`<p class="hint tok-foot">${idle?`Sign-ins that go unused for ${tokDays(idle)} are signed out`:"Sign-ins stay signed in however long they go unused"} · <a href="#/settings/users/sign-ins">change in Users</a>. Access tokens and API keys follow their own expiry.</p>`;
  return `<table class="tok-table"><thead><tr><th>Name</th><th>Access</th><th>Last used</th><th>Expires</th><th></th></tr></thead><tbody>${body}</tbody></table>${foot}`;
}
function tokBodyHtml(){
  if(!ACCESS_TOKENS.rows.length) return `<div class="tok-empty"><b>No tokens yet.</b><span>Generate one for a development session, a script or another application.</span></div>`;
  return `<div data-tok-filter>${tokFilterHtml()}</div><div data-tok-table>${tokTableHtml()}</div>`;
}
// ---- generating ----------------------------------------------------------------
function tokPickHtml(){
  const types=TOK_TYPES.filter(([k])=>k!=="join"||(ACCESS_TOKENS.data&&ACCESS_TOKENS.data.join_tokens!=null));
  return `<div class="tok-panel" data-panel="pick"><div class="tok-panel-head"><b>What kind of token?</b><button class="ghost sm" data-cancel>Cancel</button></div>
  <div class="tok-types">${types.map(([k,t,d])=>`<button class="tok-type" data-pick="${k}"><b>${t}</b><span>${d}</span></button>`).join("")}</div>
  <p class="hint">Sharing invitations are created in <a href="#/settings/sharing">Sharing</a> and remotes are paired in <a href="#/settings/remotes">Remotes &amp; devices</a>; both are pairings between two devices, not tokens you paste somewhere.</p></div>`;
}
function tokFormHead(k){
  return `<div class="tok-panel-head"><b>New ${TOK_TYPES.find(t=>t[0]===k)[1].replace(/^(Personal|App|Node)/,m=>m.toLowerCase())}</b><span class="row"><button class="ghost sm" data-back>Change type</button><button class="ghost sm" data-cancel>Cancel</button></span></div>`;
}
function tokFormFoot(label){
  return `<div class="err" id="tk-err" role="alert"></div><div class="tok-panel-foot"><button class="primary sm" data-generate>${label}</button><span class="muted">The secret is shown once, on the next screen.</span></div>`;
}
function tokFormHtml(k){
  if(k==="access") return `<div class="tok-panel" data-panel="access">${tokFormHead("access")}
    <div class="setfields">${tokTxt("tk-name","Name","","What it is for")}
    ${tokExpirySel("tk-exp","Expires","access","90","")}
    <div><label for="tk-pw">Your password</label><input id="tk-pw" type="password" autocomplete="current-password"></div></div>
    <p class="hint"><span class="tok-warn" id="tk-never" hidden>A token that never expires works until someone revokes it here. </span>Acts as <b>${esc(ME&&ME.username)} · ${tokRole(ME&&ME.is_admin)}</b> (you) and follows the account: demote or delete the account, or change its password, and the token ends. To make one for another account, sign in as that account.</p>${tokFormFoot("Generate token")}</div>`;
  if(k==="key") return `<div class="tok-panel" data-panel="key">${tokFormHead("key")}
    <div class="setfields">${tokTxt("tk-kname","Name","","e.g. Curator")}${tokExpirySel("tk-kexp","Expires","key","never","")}</div>
    ${tokScopeBoxes("tk-scope",scope=>TOK_SCOPES.find(row=>row[0]===scope)[4])}${tokFormFoot("Generate API key")}</div>`;
  if(k==="app") return `<div class="tok-panel" data-panel="app">${tokFormHead("app")}
    <div class="setfields">${tokTxt("tk-aname","Application name","","e.g. Curator household requests")}${tokTxt("tk-redir","Where it returns people after sign-in","","https://…/api/v1/auth/cinema/callback",true)}</div>
    <p class="hint">Must be an HTTPS address ending in <code>/api/v1/auth/cinema/callback</code>. Cinema gives you a client ID and a client secret to paste into the application.</p>${tokFormFoot("Create connection")}</div>`;
  return `<div class="tok-panel" data-panel="join">${tokFormHead("join")}
    <div class="setfields">${tokSel("tk-role","The new node joins as",[["voter","Voter · counts toward the majority"],["learner","Learner · follows without voting"]],"voter")}${tokSel("tk-ttl","Valid for",[["300","5 minutes"],["600","10 minutes"],["1800","30 minutes"],["3600","1 hour"]],"600")}</div>
    <p class="hint">The new node reads it from its join token file on first start. It works once; until then it is listed below.</p>${tokFormFoot("Generate join token")}</div>`;
}
function tokCopyRow(label,value,multi){
  return `<div class="tok-copy"><span>${label}</span>${multi?`<pre>${esc(value)}</pre>`:`<input readonly value="${esc(value)}" onclick="this.select()" spellcheck="false">`}<button class="ghost sm" data-copy>Copy</button></div>`;
}
function tokSecretHtml(s){
  const ends=at=>at==null?"never expires":`expires ${tokDate(at)}`;
  const once=`<p class="tok-once">Copy it now. Cinema keeps only a fingerprint and cannot show it again.</p>`;
  const head=`<div class="tok-panel-head"><b>✓ ${esc(s.title)}</b></div>`;
  const ways=rows=>`<details class="setdetails" open><summary>Ways to use it</summary><div class="setdetails-body">${rows}</div></details>`;
  const foot=text=>`<div class="tok-panel-foot"><button class="primary sm" data-cancel>Done</button><span class="muted">${text}</span></div>`;
  let body="";
  if(s.kind==="access") body=`${once}${tokCopyRow("Token",s.secret)}${ways(
    tokCopyRow("In a shell",`export PLURX_ADMIN_TOKEN=${s.secret}`)+
    tokCopyRow("Check that it works",`curl -H "Authorization: Bearer $PLURX_ADMIN_TOKEN" ${location.origin}/api/v1/me`,true)+
    tokCopyRow("For the plurxd command line",`umask 077; printf %s "$PLURX_ADMIN_TOKEN" > ~/.plurx-admin-token\nexport PLURX_ADMIN_TOKEN_FILE=~/.plurx-admin-token`,true))}
    ${foot(`Acts as ${esc(s.username)} · ${ends(s.expiresAt)} · fingerprint <code>${esc(s.fingerprint)}</code>`)}`;
  else if(s.kind==="key") body=`${once}${tokCopyRow("API key",s.secret)}${ways(
    tokCopyRow("In a shell",`export PLURX_API_KEY=${s.secret}`)+
    tokCopyRow("As a request header",`X-Api-Key: ${s.secret}`))}
    ${foot(`Can ${(s.scopes||[]).map(scope=>`<code>${esc(scope)}</code>`).join(" · ")} · ${ends(s.expiresAt)} · key ID <code>${esc(s.id)}</code>`)}`;
  else if(s.kind==="app") body=`<p class="tok-once">Copy the client secret now. Cinema keeps only a digest and cannot show it again.</p>${tokCopyRow("Issuer",s.issuer)}${tokCopyRow("Client ID",s.clientId)}${tokCopyRow("Client secret",s.secret)}
    ${foot(`Returns people to <code>${esc(s.redirect)}</code>`)}`;
  else{
    const mins=Math.max(0,Math.round((s.expiresMs-Date.now())/60000)), role=s.role==="learner"?"a non-voting read worker":"a voting member";
    body=`<p class="tok-once">Copy it now. Cinema keeps only its digest and cannot show it again.</p>${tokCopyRow("Token",s.secret)}
    <p class="hint">Until it is redeemed or expires it carries the complete authority to join a node to this cluster: treat it like a password, and do not paste it into a chat, an issue, or a shell transcript. It admits exactly one node as ${role}, Raft id ${esc(String(s.raftId))}.</p>
    <p class="hint">On the new machine — a fresh data directory with no existing plurx database — save this into an owner-only file, point <code>cluster.join_token_file</code> at it, give that node its own reachable <code>cluster.advertise_host</code>, and start plurxd. It joins on its own and deletes the file once it has finished. Full runbook: docs/OPERATIONS.md.</p>
    ${foot(`Joins as a ${s.role==="learner"?"learner":"voter"} · node ${esc(String(s.raftId))} · expires in about ${mins} min`)}`;
  }
  return `<div class="tok-panel tok-secret" data-panel="secret">${head}${body}</div>`;
}
function tokPanelHtml(){
  const p=ACCESS_TOKENS.panel;
  if(!p) return "";
  if(p==="pick") return tokPickHtml();
  if(p==="secret") return ACCESS_TOKENS.secret?tokSecretHtml(ACCESS_TOKENS.secret):"";
  return tokFormHtml(p);
}
// ---- painting --------------------------------------------------------------------
function tokPaintPanel(){
  const mount=tokMount(); if(!mount) return;
  const slot=mount.querySelector("[data-panel-slot]");
  if(slot) slot.innerHTML=tokPanelHtml();
  const open=/** @type {HTMLButtonElement|null} */(mount.querySelector("[data-generate-open]"));
  if(open) open.disabled=!ACCESS_TOKENS.data||!!ACCESS_TOKENS.panel;
}
function tokPaintList(){
  const mount=tokMount(); if(!mount) return;
  const body=mount.querySelector("[data-tok-body]");
  if(body) body.innerHTML=tokBodyHtml();
}
function tokPaintTable(){
  const mount=tokMount(); if(!mount) return;
  const table=mount.querySelector("[data-tok-table]");
  if(table) table.innerHTML=tokTableHtml(); else tokPaintList();
}
function tokError(id,message){ const el=tokEl(id); if(el) el.textContent=message; }
// "never" → null; a number of days or a picked date → Unix seconds, which the
// server takes only between a minute from now and ten years out.
function tokExpiryFrom(selectId){
  const select=tokEl(selectId), choice=select?select.value:"never";
  if(choice==="never") return {at:null};
  const now=Math.floor(Date.now()/1000);
  let at;
  if(choice==="date"){
    const raw=(tokEl(`${selectId}-date`)||{value:""}).value;
    if(!raw) return {error:"Pick the date it ends."};
    at=Math.floor(new Date(`${raw}T23:59:59`).getTime()/1000);
  }else at=now+Number(choice)*86400;
  if(!(at>=now+60)) return {error:"Pick an end date after today."};
  if(at>now+3650*86400) return {error:"Pick an end date within ten years, or Never."};
  return {at};
}
function tokTicked(prefix){
  return TOK_SCOPES.map((row,i)=>tokEl(`${prefix}-${i}`)).filter(box=>box&&box.checked).map(box=>box.value);
}
function tokShowSecret(secret){
  ACCESS_TOKENS.secret=secret; ACCESS_TOKENS.panel="secret";
  tokPaintPanel();
  const slot=tokMount()?.querySelector("[data-panel-slot]");
  if(slot&&slot.scrollIntoView) slot.scrollIntoView({block:"nearest"});
}
async function tokGenerate(button){
  const kind=ACCESS_TOKENS.panel, generation=PAGE_RENDER_GENERATION, value=id=>String((tokEl(id)||{value:""}).value||"").trim();
  tokError("tk-err","");
  let request;
  if(kind==="access"){
    const name=value("tk-name"), password=(tokEl("tk-pw")||{value:""}).value, end=tokExpiryFrom("tk-exp");
    if(!name) return tokError("tk-err","Give it a name.");
    if(end.error) return tokError("tk-err",end.error);
    if(!password) return tokError("tk-err","Enter your password to confirm.");
    request=async()=>{
      const made=await api("/me/access-tokens",{method:"POST",body:{name,expires_at:end.at,password}});
      return {kind,title:`Personal access token “${made.token.name}” created`,secret:made.secret,fingerprint:made.token.fingerprint,username:made.token.username,expiresAt:made.token.expires_at};
    };
  }else if(kind==="key"){
    const name=value("tk-kname"), scopes=tokTicked("tk-scope"), end=tokExpiryFrom("tk-kexp");
    if(!name) return tokError("tk-err","Give it a name.");
    if(!scopes.length) return tokError("tk-err","Tick at least one permission.");
    if(end.error) return tokError("tk-err",end.error);
    request=async()=>{
      // One request: the server writes the key and its end date together,
      // so a key never exists without the end it was made with.
      const made=await api("/keys",{method:"POST",body:end.at!=null?{name,scopes,expires_at:end.at}:{name,scopes}});
      return {kind,title:`API key “${made.name}” created`,secret:made.key_secret,id:made.id,scopes:made.scopes,expiresAt:made.expires_at??null};
    };
  }else if(kind==="app"){
    const name=value("tk-aname"), redirect=value("tk-redir");
    if(!name) return tokError("tk-err","Give the application a name.");
    if(!redirect) return tokError("tk-err","Enter the address it returns people to.");
    request=async()=>{
      const made=await api("/delegation/clients",{method:"POST",body:{name,redirect}});
      return {kind,title:`App connection “${made.client.name}” created`,secret:made.clientSecret,clientId:made.client.id,issuer:made.issuer,redirect:made.client.redirect};
    };
  }else if(kind==="join"){
    const role=value("tk-role")==="learner"?"learner":"voter", expires_in_seconds=Number(value("tk-ttl"))||600;
    request=async()=>{
      const made=await api(role==="learner"?"/cluster/learner-join-tokens":"/cluster/join-tokens",{method:"POST",body:{expires_in_seconds}});
      return {kind,title:"Node join token created",secret:made.token,role,raftId:made.raft_id,expiresMs:made.expires_at};
    };
  }else return;
  button.disabled=true;
  let secret;
  try{ secret=await request(); }
  catch(error){
    if(error&&error.status===401) return;
    if(!settingsCurrent(generation,"integrations")) return;
    button.disabled=false;
    if(error&&error.status===403&&error.code==="password_incorrect"){
      const pw=tokEl("tk-pw"); if(pw){ pw.value=""; pw.focus(); }
      return tokError("tk-err","That password is not right.");
    }
    return tokError("tk-err",error&&error.message||"It could not be generated.");
  }
  if(!settingsCurrent(generation,"integrations")) return;
  tokShowSecret(secret);
  return tokLoad();
}
// ---- managing ----------------------------------------------------------------------
function tokDeletePath(r){
  const raw=r.raw, fp=encodeURIComponent(r.fp);
  if(r.kind==="access") return r.own?`/me/access-tokens/${fp}`:`/users/${raw.user_id}/access-tokens/${fp}`;
  if(r.kind==="key") return `/keys/${raw.id}`;
  if(r.kind==="app") return `/delegation/clients/${encodeURIComponent(raw.id)}`;
  if(r.kind==="join") return `/cluster/join-tokens/${fp}`;
  return `/users/${raw.user_id}/devices/${fp}`;
}
async function tokRevoke(button,id){
  const r=tokRow(id); if(!r) return;
  const generation=PAGE_RENDER_GENERATION, removing=r.state==="expired"&&r.kind!=="signin";
  button.disabled=true;
  try{ await api(tokDeletePath(r),{method:"DELETE"}); }
  catch(error){
    if(error&&error.status===401) return;
    if(!settingsCurrent(generation,"integrations")) return;
    button.disabled=false;
    if(tokEl("tk-ed-err")) return tokError("tk-ed-err",error.message||"It could not be revoked.");
    return toast(error.message||"It could not be removed.");
  }
  if(!settingsCurrent(generation,"integrations")) return;
  toast(`${TOK_KINDS[r.kind].one} ${removing?"removed":"revoked"}`);
  ACCESS_TOKENS.rows=ACCESS_TOKENS.rows.filter(row=>row.id!==id);
  if(ACCESS_TOKENS.open===id) ACCESS_TOKENS.open=ACCESS_TOKENS.confirm=ACCESS_TOKENS.edit=null;
  if(ACCESS_TOKENS.filter!=="all"&&!ACCESS_TOKENS.rows.some(row=>row.kind===ACCESS_TOKENS.filter)) ACCESS_TOKENS.filter="all";
  tokPaintList();
  return tokLoad();
}
async function tokSave(button,what){
  const r=tokRow(ACCESS_TOKENS.open); if(!r) return;
  const generation=PAGE_RENDER_GENERATION, raw=r.raw;
  const base=r.kind==="access"?`/me/access-tokens/${encodeURIComponent(r.fp)}`:r.kind==="key"?`/keys/${raw.id}`:`/delegation/clients/${encodeURIComponent(raw.id)}`;
  tokError("tk-ed-err","");
  let request;
  if(what==="rename"){
    const name=String((tokEl("tk-ed-name")||{value:""}).value||"").trim();
    if(!name) return tokError("tk-ed-err","Give it a name.");
    request=()=>api(base,{method:"PATCH",body:{name}});
  }else if(what==="expiry"){
    const end=tokExpiryFrom("tk-ed-exp");
    if(end.error) return tokError("tk-ed-err",end.error);
    const body={expires_at:end.at};
    if(r.kind==="access"&&raw.expires_at!=null&&(end.at==null||end.at>raw.expires_at)){
      const password=(tokEl("tk-ed-pw")||{value:""}).value;
      if(!password) return tokError("tk-ed-err","Enter your password to make it last longer.");
      body.password=password;
    }
    request=()=>api(base,{method:"PATCH",body});
  }else if(what==="scopes"){
    const scopes=tokTicked("tk-ed-scope");
    if(!scopes.length) return tokError("tk-ed-err","Tick at least one permission.");
    request=()=>api(base,{method:"PATCH",body:{scopes}});
  }else if(what==="replace"){
    if(r.kind==="access"){
      const password=(tokEl("tk-ed-pw")||{value:""}).value;
      if(!password) return tokError("tk-ed-err","Enter your password to confirm.");
      request=async()=>{ const made=await api(`${base}/replace`,{method:"POST",body:{password}});
        return {kind:"access",title:`New secret for “${made.token.name}”`,secret:made.secret,fingerprint:made.token.fingerprint,username:made.token.username,expiresAt:made.token.expires_at}; };
    }else if(r.kind==="key") request=async()=>{ const made=await api(`${base}/replace`,{method:"POST"});
      return {kind:"key",title:`New secret for “${made.name}”`,secret:made.key_secret,id:made.id,scopes:made.scopes,expiresAt:made.expires_at??null}; };
    else request=async()=>{ const made=await api(`${base}/secret`,{method:"POST"});
      return {kind:"app",title:`New secret for “${made.client.name}”`,secret:made.clientSecret,clientId:made.client.id,issuer:made.issuer,redirect:made.client.redirect}; };
  }else return;
  button.disabled=true;
  let result;
  try{ result=await request(); }
  catch(error){
    if(error&&error.status===401) return;
    if(!settingsCurrent(generation,"integrations")) return;
    button.disabled=false;
    if(error&&error.status===403&&error.code==="password_incorrect"){
      const pw=tokEl("tk-ed-pw"); if(pw){ pw.value=""; pw.focus(); }
      return tokError("tk-ed-err","That password is not right.");
    }
    return tokError("tk-ed-err",error&&error.message||"It could not be saved.");
  }
  if(!settingsCurrent(generation,"integrations")) return;
  ACCESS_TOKENS.edit=null;
  if(what==="replace"){
    ACCESS_TOKENS.open=null;
    tokPaintTable();
    tokShowSecret(result);
  }else{
    toast("Saved");
    tokPaintTable();
  }
  return tokLoad();
}
async function tokToggleKey(button,id){
  const r=tokRow(id); if(!r) return;
  const generation=PAGE_RENDER_GENERATION;
  button.disabled=true;
  try{ await api(`/keys/${r.raw.id}`,{method:"PATCH",body:{disabled:!r.raw.disabled}}); }
  catch(error){
    if(error&&error.status===401) return;
    if(settingsCurrent(generation,"integrations")){ button.disabled=false; toast(error.message||"It could not be changed."); }
    return;
  }
  if(!settingsCurrent(generation,"integrations")) return;
  toast(r.raw.disabled?"API key enabled":"API key disabled");
  return tokLoad();
}
async function tokCopy(button){
  const box=button.closest(".tok-copy"), field=/** @type {HTMLInputElement|null} */(box&&box.querySelector("input,pre"));
  if(!field) return;
  const text=field.tagName==="PRE"?field.textContent:field.value;
  try{ await navigator.clipboard.writeText(text); toast("Copied"); }
  catch(e){ toast("This browser won't copy over plain HTTP — select the text to copy it"); }
}
// ---- events: one delegated handler per kind on the card ---------------------------
function tokClick(event){
  const t=event.target&&event.target.closest?event.target.closest("button"):null;
  if(!t||t.disabled) return;
  const d=t.dataset, s=ACCESS_TOKENS;
  const closeDrawer=()=>{ s.open=s.confirm=s.edit=null; };
  if(d.filter||d.filterGo){ s.filter=d.filter||d.filterGo; closeDrawer(); return tokPaintList(); }
  if("generateOpen" in d){ s.panel="pick"; s.secret=null; return tokPaintPanel(); }
  if(d.pick){ s.panel=d.pick; tokPaintPanel(); const first=tokEl({access:"tk-name",key:"tk-kname",app:"tk-aname",join:"tk-role"}[d.pick]); if(first&&first.focus) first.focus(); return; }
  if("back" in d){ s.panel="pick"; return tokPaintPanel(); }
  if("cancel" in d){ s.panel=""; s.secret=null; return tokPaintPanel(); }
  if("generate" in d) return tokGenerate(t);
  if("copy" in d) return tokCopy(t);
  if(d.open){ const same=s.open===d.open; closeDrawer(); if(!same) s.open=d.open; return tokPaintTable(); }
  if(d.revoke){ s.open=d.revoke; s.confirm=d.revoke; s.edit=null; return tokPaintTable(); }
  if("keep" in d){ const r=tokRow(s.open); s.confirm=null; if(r&&r.kind==="signin") s.open=null; return tokPaintTable(); }
  if(d.confirmRevoke) return tokRevoke(t,d.confirmRevoke);
  if(d.remove) return tokRevoke(t,d.remove);
  if(d.edit){ s.edit=d.edit; s.confirm=null; return tokPaintTable(); }
  if("editCancel" in d){ s.edit=null; return tokPaintTable(); }
  if(d.save) return tokSave(t,d.save);
  if(d.toggle) return tokToggleKey(t,d.toggle);
  if("signout" in d) return logout();
  if("retry" in d){ const mount=tokMount(); if(mount) mount.dataset.state="loading"; return accessTokensMount(); }
}
function tokInput(event){
  const t=event.target;
  if(!t||!t.dataset||!("tokSearch" in t.dataset)) return;
  ACCESS_TOKENS.query=t.value; ACCESS_TOKENS.open=ACCESS_TOKENS.confirm=ACCESS_TOKENS.edit=null;
  tokPaintTable();
}
// An expiry select reveals its date field; Never adds the warning on a token.
function tokChange(event){
  const t=event.target;
  if(!t||!t.id||!["tk-exp","tk-kexp","tk-ed-exp"].includes(t.id)) return;
  const date=tokEl(`${t.id}-date`); if(date) date.hidden=t.value!=="date";
  const warn=t.id==="tk-exp"?tokEl("tk-never"):null; if(warn) warn.hidden=t.value!=="never";
}

async function openSubtitleProvider(button){
  const panel=document.getElementById("subtitle-provider-form");
  button.disabled=true;
  try{
    const settings=await api("/subtitle-provider");
    if(!panel.isConnected)return;
    panel.innerHTML=`<p>${settings.configured?"OpenSubtitles is configured. Leave secrets blank to keep them.":"Add an OpenSubtitles API key to enable subtitle downloads."} <a href="https://www.opensubtitles.com/consumers" target="_blank" rel="noopener">Create an API key</a>.</p>
      <label for="os-key">API key</label><input id="os-key" type="password" autocomplete="off">
      <label for="os-user">Account username (optional)</label><input id="os-user" autocomplete="off" value="${esc(settings.username||"")}">
      <label for="os-password">Account password (optional)</label><input id="os-password" type="password" autocomplete="new-password">
      <label for="os-languages">Automatic languages (up to three codes, separated by commas)</label><input id="os-languages" value="${esc((settings.languages||["en"]).join(", "))}" placeholder="en, fr">
      <p class="muted">Downloads use the provider’s allowance. An account can provide a higher allowance.</p>
      <button class="sm" onclick="saveSubtitleProvider(false)">Save</button>
      <button class="ghost sm" onclick="saveSubtitleProvider(true)">Disable and clear credentials</button><div id="os-status" role="status"></div>`;
  }catch(e){if(panel.isConnected)panel.textContent=e.message||"Could not load OpenSubtitles settings.";}
  finally{button.disabled=false;}
}

async function saveSubtitleProvider(clear){
  const status=document.getElementById("os-status");
  const key=document.getElementById("os-key"),password=document.getElementById("os-password");
  const body=clear?{api_key:"",username:"",password:"",automatic:false}:{username:document.getElementById("os-user").value.trim(),languages:document.getElementById("os-languages").value.split(",").map(v=>v.trim()).filter(Boolean)};
  if(!clear&&key.value.trim())body.api_key=key.value.trim();
  if(!clear&&password.value)body.password=password.value;
  status.textContent="Saving…";
  try{await api("/subtitle-provider",{method:"PUT",body});key.value="";password.value="";status.textContent=clear?"OpenSubtitles disabled.":"Saved.";}
  catch(e){status.textContent=e.message||"Could not save OpenSubtitles settings.";}
}
function presetOpts(pairs, cur, label){
  cur=(cur==null?"":String(cur));
  const opts=pairs.slice();
  if(cur!=="" && !opts.some(([v])=>v===cur)) opts.unshift([cur, label?label(cur):cur]);
  return opts.map(([v,l])=>`<option value="${esc(v)}" ${cur===v?'selected':''}>${esc(l)}</option>`).join("");
}
function analysisSettingsPanel(settings,snapshot,readiness){
  const card=setCard(`${cardHead("Index analysis","Foreground playback always wins: analysis only runs while the media worker is idle.")}
      ${togRow("an-enabled","Durable analysis queue and shared index cache","Manual Analyze and Retry actions use the queue; background analysis discovers eligible files on the cadence below. Pausing either keeps completed indexes; titles without one use Live HLS when live recovery is on in Playback.",settings.vod_index_cluster_cache)}
      <div class="setfields">
        <div><label for="an-every">Background analysis</label><select id="an-every" style="min-width:220px">${presetOpts([["0","Paused"],["15","Every 15 minutes"],["60","Hourly"],["360","Every 6 hours"],["1440","Daily"]],settings.vod_index_mins)}</select></div>
      </div>
      <h2 class="section">Retry policy</h2>
      <div class="setfields">
        <div><label for="an-attempts">Maximum attempts</label><input id="an-attempts" type="number" min="1" max="20" value="${esc(settings.analysis_max_attempts||5)}"></div>
        <div><label for="an-lease">Claim lease (seconds)</label><input id="an-lease" type="number" min="15" max="600" value="${esc(settings.analysis_lease_secs||60)}"></div>
        <div><label for="an-backoff-base">Initial backoff (seconds)</label><input id="an-backoff-base" type="number" min="1" max="300" value="${esc(settings.analysis_backoff_base_secs||5)}"></div>
        <div><label for="an-backoff-max">Maximum backoff (seconds)</label><input id="an-backoff-max" type="number" min="1" max="3600" value="${esc(settings.analysis_backoff_max_secs||300)}"></div>
      </div>
      <div class="err" id="an-error"></div>
      ${setCardFoot("saveAnalysisSettings")}`);
  return `${setHead("Analysis","Content analysis verifies each source and builds the fragment index VOD HLS plays from.",`<a class="ghost sm" href="#/analysis" style="text-decoration:none">Open analysis workspace</a>`)}<div id="analysis-settings-summary">${analysisSummaryCard(snapshot||{enabled:false},"settings")}</div>
    ${card}${subtitleBackfillCard(settings,readiness)}
    <div class="card"><h2 class="section" style="margin-top:0">How a file becomes VOD HLS ready</h2>
      <div class="analysis-diag-grid"><b>1 · Verify</b><span>Read and hash the exact source without blocking playback.</span><b>2 · Index</b><span>Build a complete fragment timeline on an eligible media worker.</span><b>3 · Publish</b><span>Store the content-addressed artifact and mark the file VOD HLS ready.</span></div>
    </div>`;
}
function playbackPanel(settings,readiness){
  const vodWorking=Number(settings.vod_working_set_bytes)||(8*1024*1024*1024);
  const vodMaterialize=Number(settings.vod_materialize_budget_secs)||30;
  const vodBlockedGets=Number(settings.vod_blocked_get_cap)||64;
  const active=SERVER&&Number.isFinite(SERVER.active_transcodes)?`<span class="pill">${SERVER.active_transcodes} active stream${SERVER.active_transcodes===1?"":"s"}</span>`:"";
  const defaults=setCard(`${cardHead("Defaults for every player","All players · Applies to new playback on web, Apple and Android. Anime dual-audio still prefers the original audio with subtitles.")}
      <div class="setfields">
        <div><label for="pal">Audio language</label><select id="pal">${langOpts(settings.default_audio_lang)}</select></div>

      </div>
      <div class="err" id="perr"></div>
      ${setCardFoot("savePlaybackDefaults")}`);
  const streaming=setCard(`${cardHead("Streaming","Server delivery · Changes apply to new sessions. Existing playback keeps its current settings.",active)}
      ${togRow("pvod","VOD HLS — a fixed, seekable timeline","Preferred. Needs the file's analysis index; schedules and queue health are in Analysis.",settings.vod_presentation)}
      <div class="setfields">
        <div><label for="pvws">VOD working set</label><select id="pvws" style="min-width:190px">${presetOpts([[String(2*1024**3),"2 GB"],[String(4*1024**3),"4 GB"],[String(8*1024**3),"8 GB — recommended"],[String(16*1024**3),"16 GB"],[String(32*1024**3),"32 GB"]],vodWorking)}</select></div>
        <div><label for="pvmb">Producer deadline</label><select id="pvmb" style="min-width:190px">${presetOpts([["30","30 seconds — recommended"],["45","45 seconds"],["60","60 seconds"]],vodMaterialize,v=>`${v} seconds`)}</select></div>
        <div><label for="pvbg">Waiting segment requests</label><select id="pvbg" style="min-width:230px">${presetOpts([["16","16 — a few viewers"],["64","64 — recommended"],["128","128"],["256","256 — a busy household"]],vodBlockedGets,v=>`${v} requests`)}</select></div>
        <div><label for="prr">Stream pace after the first 30 s</label><select id="prr" style="min-width:230px">
          <option value="2" ${settings.stream_readrate==='2'?'selected':''}>2× — gentlest</option>
          <option value="4" ${settings.stream_readrate==='4'?'selected':''}>4× — recommended</option>
          <option value="8" ${settings.stream_readrate==='8'?'selected':''}>8×</option>
          <option value="0" ${settings.stream_readrate==='0'?'selected':''}>Unlimited — wired networks only</option></select></div>
      </div>
      <div class="hint">The first 30 seconds always arrive at full speed so starting and seeking stay instant; the pace applies after that. Unlimited lets one stream take the entire link, which on Wi-Fi can crowd out everything else on the network.</div>
      <h2 class="section">Transcode buffering</h2>
      <p class="sub" style="margin:0">How much of a head start a transcoded or repackaged stream builds before it settles down. The head start <em>is</em> the buffer a player has to survive a network hiccup: raise it if 4K stutters, lower it if streams eat too much disk. The transcoder pauses at the buffer limit and resumes when you catch up.</p>
      <div class="setfields">
        <div><label for="phb">Head start</label><select id="phb" style="min-width:200px">${presetOpts([["30","30 seconds"],["90","90 seconds — recommended"],["180","3 minutes"],["0","None"]], settings.hls_burst_secs, v=>`${v} seconds`)}</select></div>
        <div><label for="phr">Then pace at</label><select id="phr" style="min-width:200px">${presetOpts([["1.5","1.5× — gentlest"],["2","2× — recommended"],["4","4×"],["0","Unlimited"]], settings.hls_readrate, v=>`${v}×`)}</select></div>
        <div><label for="pha">Buffer limit</label><select id="pha" style="min-width:200px">${presetOpts([["60","1 minute"],["180","3 minutes — recommended"],["600","10 minutes"],["0","No limit — needs disk"]], settings.hls_ahead_max_secs, v=>`${v} seconds`)}</select></div>
      </div>
      <div class="err" id="serr"></div>
      ${setCardFoot("saveStreaming")}`);
  const local=setCard(`${cardHead("This browser only","Saved in this browser. Nothing here reaches the server or another viewer.",`<span class="pill acc">local</span>`)}
      ${togRow("autonext","Auto-play the next episode when one finishes","",autoNextOn(),'onchange="setAutoNext(this.checked)"')}
      <div class="tog"><span>Measured playback limits<small>When an original stream loses visible frames, this browser remembers that exact media load — codec/profile, resolution, bit depth, dynamic range, and a 10 Mb/s bitrate band — and lets <b>Auto</b> transcode it next time instead of stuttering first. A measurement expires after 30 days; <b>Quality → Original</b> always bypasses it.</small></span></div>
      <div class="row" id="dlrow">${decodeLimitsSummary()}</div>`,{local:true});
  // Chapter thumbnails and both decoder controls graduated from Developer on
  // 2026-09-28; quality switching, this browser's second player and the PGS
  // overlay on 2026-10-10 (Paul's Developer lifecycle). Each keeps its own Save.
  return `${setHead("Playback","How streams start, how they are delivered, and what every player picks by default.")}${defaults}${openInCard()}${hdrDisplayPeakCard()}${local}${chapterThumbnailsCard(settings,readiness)}${preparedQualityCard(settings,readiness)}${preparedHandoffBrowserCard()}${pgsOverlayCard(settings,readiness)}<div class="setsection" id="enable-dolby-vision-processing"><h2>Dolby Vision and HDR</h2></div>${dolbyVisionHdrProcessingCard(settings,readiness)}${displayTargetHdr10Card(settings,readiness)}${dolbyVisionFelReencodeCard(settings,readiness)}${dolbyVisionRefitCard(settings,readiness)}<div class="setsection" id="enable-output-preparation"><h2>Reusable output</h2></div>${outputPreparationCard(settings,readiness)}<details class="setdetails"><summary>Advanced server delivery</summary>${streaming}${vodReorderCard(settings)}${rateControlCard(settings)}${liveHlsRecoveryCard(settings,readiness)}${playbackProtocolCard(settings,readiness)}${verifiedDecodeCard(settings)}${decodeRecoveryCard(settings)}</details>`;
}

function searchSettingsCard(readiness){
  return setCard(`${cardHead("Search and classification","Local text search, channel rules and automatic metadata labels are always available. Optionally add search by meaning using an embedded model.")}
    <p class="hint">Semantic search downloads approximately 91 MB once per node and uses additional CPU and memory for indexing.</p>
    <details class="setdetails"><summary>Search diagnostics</summary><div class="setdetails-body">
      ${devReq(readiness,"embedded_semantic_search","runtime","Embedded CPU runtime","Included in ordinary builds; no inference service is required.")}
      ${devReq(readiness,"embedded_semantic_search","model","Verified model loaded","The model is downloaded when semantic search is enabled.")}
      ${devReq(readiness,"embedded_semantic_search","index","Local semantic index","Readiness is advisory and does not override your saved choice.")}
    </div></details>
    <button class="ghost" onclick="showSearchSettings()">Search settings</button>`);
}

function windowsServerCard(settings,readiness){
  return setCard(`${cardHead("Windows server","Native runtime, media engine and measured hardware status.",`<span class="pill">advisory</span>`)}
      ${togRow("dvwin","Enable permanent Dolby Vision conversion","Allows Profile 7 media to be converted to a verified Profile 8.1 replacement on Windows. This saved choice is authoritative; readiness below is advice only.",settings.dolby_vision_convert)}
      <div class="hint">These readings never enable or disable a feature. A failed or absent hardware probe keeps the ordinary software encoder available.</div>
      <details class="setdetails"><summary>Runtime and hardware readiness</summary><div class="setdetails-body">
      ${devReq(readiness,"windows_server","native_runtime","Native Windows runtime","The Windows build requires x64 Windows 10 1809 or Server 2019+, NTFS/ReFS managed storage, Job Objects and the embedded long-path manifest.")}
      ${devReq(readiness,"windows_server","ffmpeg_runtime","FFmpeg runtime","Point PLURX_FFMPEG and PLURX_FFPROBE at the packaged jellyfin-ffmpeg build. The exact binaries are measured at startup.")}
      ${devReq(readiness,"windows_server","nvenc","NVIDIA NVENC","NVENC is admitted only when the installed driver and this FFmpeg pass the ordinary startup and forced-IDR probes.")}
      ${devReq(readiness,"windows_server","qsv","Intel Quick Sync","Quick Sync is admitted only when D3D11 device initialization, encode and forced-IDR probes succeed on this node.")}
      <p class="devcheck-note">Advisory only. Unmet hardware rows mean software fallback, not a hidden gate.</p>
      </div></details>
      <div class="err" id="winerr" role="alert"></div>${setCardFoot("saveWindowsCompatibility")}`);
}

// Stored PGS tracks (Maintenance) and subtitle backfill (Analysis) graduated
// from Developer on 2026-10-10.
// Stored PGS tracks.
//
// Both halves of the subtitle-source store, behind one switch: the
// fragment-index pass keeps every PGS track it reads, and the overlay and the
// burn path read a kept track instead of demuxing the whole source again. On
// by default. Off stops the pass keeping tracks and makes both paths ignore
// what is stored, which is how a wrong stored artifact is taken out of service
// without a redeploy. The startup self-test and cache probes are advisory
// readings for the operator; they never override the saved switch.
function subtitleStoredSourcesCard(s,readiness){
  const enabled=s.subtitle_stored_sources!==false;
  const state=enabled
    ? `<span class="pill" style="color:var(--good);border-color:var(--good)">enabled</span>`
    : `<span class="pill">disabled</span>`;
  return setCard(`${cardHead("Keep and read stored PGS tracks","Keep each PGS track while a file is indexed, and serve the PGS overlay and burned PGS subtitles from it instead of reading the whole source again.",state)}
      ${togRow("subsrc",`Use stored PGS tracks`,`Applies immediately to the next index pass, new overlay preparations and burned sessions. This checkbox is authoritative: nothing below turns it on or off.`,enabled)}
      <div class="hint">On by default. Off stops the index pass keeping tracks and makes both consumers ignore the store and read the source as they always have.</div>
      <details class="setdetails"><summary>What it needs</summary><div class="setdetails-body">
      ${devReq(readiness,"subtitle_stored_sources","stored_source_producer","Something fills the store","The fragment-index pass keeps each PGS track as it reads the file, with the tracks attempted and their verdicts since this process started.")}
      ${devReq(readiness,"subtitle_stored_sources","stored_source_self_test","The startup self-test passed","At startup the configured ffmpeg runs the index argv with the tee over a tiny synthetic file with one corrupted track. Review its result before relying on stored tracks.")}
      ${devReq(readiness,"subtitle_stored_sources","stored_source_local_cache","The cache is on a local filesystem","A stage on NFS, SMB or FUSE could stall the demuxer shared with the index pass.")}
      ${devReq(readiness,"subtitle_stored_sources","stored_source_free_space","The cache has room for the stage","Keep at least 1 GiB or 2% free, whichever is larger; stages share the index cache disk.")}
      ${devReq(readiness,"subtitle_stored_sources","stored_source_lookups","Lookups answered from the store","How many overlay and burn lookups this process served from a stored track, answered as having no cues, or passed through to extraction.")}
      <p class="devcheck-note">Advisory only: no result disables the switch or overrides your saved choice.</p>
      </div></details>
      <div class="err" id="subsrcerr" role="alert"></div>
      ${setCardFoot("saveSubtitleStoredSources")}`,{id:"subsrccard"});
}
async function saveSubtitleStoredSources(btn){
  const err=document.getElementById("subsrcerr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    const saved=await api("/settings",{method:"PUT",body:{
      subtitle_stored_sources:(/** @type {HTMLInputElement} */ (document.getElementById("subsrc"))).checked}});
    cacheSettings(saved);
    toast("Stored subtitle track setting saved"); if(btn) setCardSaved(btn);
    const card=document.getElementById("subsrccard");
    if(card) card.outerHTML=subtitleStoredSourcesCard(saved,DEVELOPER_READINESS);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
function subtitleBackfillCard(s,readiness){
  const enabled=!!s.subtitle_backfill;
  return setCard(`${cardHead("Backfill subtitle tracks","Use otherwise idle analysis capacity to prepare uncovered subtitle tracks.",`<span class="pill${enabled?" ok":""}">${enabled?"enabled":"off"}</span>`)}
      ${togRow("subbackfill",`Backfill uncovered tracks`,`Enqueues at most eight files per discovery pass while workers are idle.`,enabled)}
      <details class="setdetails"><summary>Current work and readiness</summary><div class="setdetails-body">
      ${devReq(readiness,"subtitle_backfill","backfill_lease","Exclusive backfill lease","One node holds the cluster lease during each pass; no holder between passes is normal.")}
      ${devReq(readiness,"subtitle_backfill","backfill_enqueued","Files enqueued here","Count of files this process has added to the analysis queue since startup.")}
      ${devReq(readiness,"subtitle_backfill","backfill_remaining","Eligible files remaining","Files with an uncovered eligible subtitle ordinal, excluding active and cooling requests.")}
      ${devReq(readiness,"subtitle_backfill","backfill_bytes","Estimated source bytes","Source sizes for those eligible files; actual output is much smaller.")}
      <p class="devcheck-note">Advisory only. The switch remains available regardless of the reported status.</p>
      </div></details><div class="err" id="subbackfillerr" role="alert"></div>${setCardFoot("saveSubtitleBackfill")}`,{id:"subbackfillcard"});
}
async function saveSubtitleBackfill(btn){
  const err=document.getElementById("subbackfillerr");err.textContent="";if(btn)btn.disabled=true;
  try{
    const saved=cacheSettings(await api("/settings",{method:"PUT",body:{subtitle_backfill:(/** @type {HTMLInputElement} */ (document.getElementById("subbackfill"))).checked}}));
    const card=document.getElementById("subbackfillcard");if(card)card.outerHTML=subtitleBackfillCard(saved,DEVELOPER_READINESS);
    toast("Subtitle backfill setting saved");if(btn)setCardSaved(btn);
  }catch(error){err.textContent=error.message;if(btn)btn.disabled=false;}
}
