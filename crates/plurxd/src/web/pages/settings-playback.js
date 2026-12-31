"use strict";
// ---- playback defaults + Trakt (settings page) -----------------------------
const LANG_CHOICES=[["eng","English"],["jpn","Japanese"],["spa","Spanish"],["fre","French"],
  ["ger","German"],["ita","Italian"],["por","Portuguese"],["rus","Russian"],["kor","Korean"],
  ["chi","Chinese"],["hin","Hindi"],["ara","Arabic"],["nld","Dutch"],["swe","Swedish"],
  ["pol","Polish"],["nor","Norwegian"],["dan","Danish"],["fin","Finnish"],["tur","Turkish"],
  ["tha","Thai"],["vie","Vietnamese"],["ukr","Ukrainian"],["ces","Czech"],["ell","Greek"],
  ["heb","Hebrew"],["hun","Hungarian"],["ron","Romanian"]];
function langOpts(cur){ return LANG_CHOICES.map(([v,l])=>`<option value="${v}" ${cur===v?'selected':''}>${l}</option>`).join(""); }
async function saveAnalysisSettings(btn){
  const err=document.getElementById("an-error"); if(err) err.textContent="";
  if(btn) btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      vod_index_mins:Number(document.getElementById("an-every").value),
      analysis_max_attempts:Number(document.getElementById("an-attempts").value),
      analysis_lease_secs:Number(document.getElementById("an-lease").value),
      analysis_backoff_base_secs:Number(document.getElementById("an-backoff-base").value),
      analysis_backoff_max_secs:Number(document.getElementById("an-backoff-max").value),
    }}));
    const snapshot=await SETTINGS_ENDPOINTS.analysis();
    SETTINGS_DATA.analysis=snapshot; SETTINGS_LOADED.add("analysis");
    if(settingsCurrent(PAGE_RENDER_GENERATION,"analysis")) renderSettings();
    toast("Analysis settings saved");
  }catch(error){ if(err) err.textContent=error.message; if(btn) btn.disabled=false; }
}
async function savePlaybackDefaults(btn){
  const err=document.getElementById("perr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      default_audio_lang:document.getElementById("pal").value}}));
    toast("Playback defaults saved"); if(btn) setCardSaved(btn);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
async function saveStreaming(btn){
  const err=document.getElementById("serr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      stream_readrate:document.getElementById("prr").value,
      hls_readrate:document.getElementById("phr").value,
      hls_burst_secs:document.getElementById("phb").value,
      hls_ahead_max_secs:document.getElementById("pha").value,
      vod_presentation:document.getElementById("pvod").checked,
      vod_working_set_bytes:document.getElementById("pvws").value,
      vod_block_budget_secs:"8",
      vod_materialize_budget_secs:document.getElementById("pvmb").value,
      vod_blocked_get_cap:document.getElementById("pvbg").value}}));
    toast("Streaming settings saved"); if(btn) setCardSaved(btn);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
async function savePlaybackCompatibility(btn){
  const err=document.getElementById("dverr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      playback_control_protocol_v1:document.getElementById("pcpv1").checked}}));
    toast("Playback compatibility saved"); if(btn) setCardSaved(btn);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
async function saveLiveHlsRecovery(btn){
  const err=document.getElementById("dvlrerr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      vod_live_recovery:document.getElementById("dvlr").checked}}));
    toast("Live HLS recovery setting saved"); if(btn) setCardSaved(btn);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
// The DVR fields go on their own, never mixed with the Live TV tuple: that
// tuple's write is a generation CAS, and a request carrying both would let one
// commit while the other reported 409. The server refuses the mixture with a
// 400 rather than let a client find that out the interesting way.
async function saveDvrSettings(btn){
  const err=document.getElementById("dvrerr"); err.textContent="";
  const number=(id,fallback)=>{
    const value=Number(document.getElementById(id).value);
    return Number.isFinite(value)?value:fallback;
  };
  if(btn) btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      dvr_enabled:document.getElementById("dvrenabled").checked,
      dvr_root:document.getElementById("dvrroot").value.trim(),
      dvr_free_floor_gb:number("dvrfloor",50),
      dvr_tuner_reserve:number("dvrreserve",1),
      dvr_pad_start_s:number("dvrpadstart",60),
      dvr_pad_end_s:number("dvrpadend",120),
      dvr_reminder_lead_s:number("dvrlead",300),
      dvr_webhook_url:document.getElementById("dvrwebhook").value.trim()}}));
    toast("Recording settings saved"); if(btn) setCardSaved(btn);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
async function saveLibraryChannelsSettings(btn){
  const err=document.getElementById("lcdeverr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      library_channel_subject_matching_enabled:document.getElementById("lcsubjectenabled").checked,
      library_channels_enabled:document.getElementById("lcenabled").checked}}));
    toast("Library-channel setting saved"); if(btn) setCardSaved(btn);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
async function saveVerifiedDecode(btn){
  const err=document.getElementById("dhqerr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    // Re-render from the response rather than the request: the server decides
    // whether the request is in force, and the operator needs to see that
    // answer and not their own click reflected back at them.
    const saved=await api("/settings",{method:"PUT",body:{
      decoder_health_qualified_artifacts:document.getElementById("dhqa").checked}});
    cacheSettings(saved);
    toast("Verified decode setting saved"); if(btn) setCardSaved(btn);
    // Replace this card only. A full panel re-render would rebuild the other
    // Playback cards and silently discard anything typed into them — Streaming
    // and the other Advanced server delivery cards stage unsaved edits.
    const card=document.getElementById("vdcard");
    if(card) card.outerHTML=verifiedDecodeCard(saved);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
async function saveChapterThumbnails(btn){
  const err=document.getElementById("chthumberr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    const saved=await api("/settings",{method:"PUT",body:{
      chapter_thumbnails:document.getElementById("chthumb").checked}});
    cacheSettings(saved);
    toast("Chapter thumbnail setting saved"); if(btn) setCardSaved(btn);
    const card=document.getElementById("chthumbcard");
    if(card) card.outerHTML=chapterThumbnailsCard(saved,DEVELOPER_READINESS);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
async function saveScrubPreviews(btn){
  const err=document.getElementById("scrubpreverr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    const saved=await api("/settings",{method:"PUT",body:{
      scrub_previews:(/** @type {HTMLInputElement} */ (document.getElementById("scrubprev"))).checked}});
    cacheSettings(saved);
    toast("Seek bar preview setting saved"); if(btn) setCardSaved(btn);
    const card=document.getElementById("scrubprevcard");
    if(card) card.outerHTML=scrubPreviewsCard(saved,DEVELOPER_READINESS);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
async function saveAutomaticDecoderRecovery(btn){
  const err=document.getElementById("adrerr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    const saved=await api("/settings",{method:"PUT",body:{
      automatic_decoder_recovery:document.getElementById("adr").checked}});
    cacheSettings(saved);
    toast("Automatic decoder recovery setting saved"); if(btn) setCardSaved(btn);
    const card=document.getElementById("drcard");
    if(card) card.outerHTML=decodeRecoveryCard(saved);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
function monarrCardHtml(){
  const url=(SETTINGS&&SETTINGS.monarr_url)||"";
  const key=(SETTINGS&&SETTINGS.monarr_api_key)||"";
  const on=(SETTINGS&&SETTINGS.monarr_configured);
  return setCard(`${cardHead("Curator","A <b>Coming soon</b> rail on the home screen from Curator's calendar — episodes airing and films due in the next four weeks. Optional; leave empty for no rail.",`<span class="pill${on?" ok":""}">${on?"paired":"not paired"}</span>`)}
    <div class="setfields">
      <div><label for="mnurl">Curator URL</label><input id="mnurl" placeholder="http://curator:7676" value="${esc(url)}" style="min-width:220px"></div>
      <div><label for="mnkey">API key <span class="muted">— Settings → Security in Curator</span></label><input id="mnkey" type="password" autocomplete="off" value="${esc(key)}" onfocus="this.type='text'" onblur="this.type='password'" style="min-width:220px"></div>
    </div>
    <div class="hint">plurx keeps the key server-side and calls Curator for you, so it is never sent to a browser.</div>
    ${togRow("mnsync","Send watch state to monarr","Off by default. When on, plurx tells Curator what was watched <b>and by which Cinema user</b>, so Curator can prefer upgrades for shows someone is following. That is viewing history leaving plurx — turn it on only if you want Curator to have it. Nothing is ever deleted as a result.",SETTINGS&&SETTINGS.monarr_watched_sync)}
    <div class="err" id="mnerr"></div>
    <div class="setfoot"><button class="primary sm" disabled onclick="saveMonarr(this)">Save</button>
      <button class="ghost sm" onclick="testMonarr()">Test connection</button>
      <span id="mnstat" class="muted" style="font-size:12px"></span><span class="setstate">Saved</span></div>
    <div id="mnqueue" class="hint"></div><p><a href="#/curator-connections">Manage optional Curator sign-in connections</a> · separate from calendar and watch-state integration credentials.</p>`,{id:"monarrcard"});
}
async function testMonarr(){
  const el=document.getElementById("mnstat"), q=document.getElementById("mnqueue");
  el.textContent="checking…"; if(q) q.textContent="";
  try{
    const st=await api("/monarr/status");
    if(!st.configured){ el.textContent="✗ not configured"; return; }
    el.textContent = st.reachable
      ? `✓ connected${st.version?` · Curator ${st.version}`:""}`
      : `✗ ${st.error||"no answer"}`;
    // The outbox is the other half of "is it working": a reachable Curator
    // with a hundred pending notifications is a different problem from an
    // unreachable one, and both look identical without this.
    if(q && (st.watched_pending||st.watched_sent||st.watched_failed)){
      q.textContent = `Watch notifications — ${st.watched_sent} sent`
        + (st.watched_pending?`, ${st.watched_pending} waiting`:"")
        + (st.watched_failed?`, ${st.watched_failed} failed`:"");
    }
  }catch(e){ el.textContent="✗ "+(e.message||String(e)); }
}
async function saveMonarr(btn){
  const err=document.getElementById("mnerr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      monarr_url:document.getElementById("mnurl").value.trim(),
      monarr_api_key:document.getElementById("mnkey").value.trim(),
      monarr_watched_sync:document.getElementById("mnsync").checked}}));
    toast("monarr settings saved"); if(btn) setCardSaved(btn);
    testMonarr(); // saving without checking is how a typo survives a week
  }catch(e){ err.textContent=e.message||String(e); if(btn) btn.disabled=false; }
}
function traktCardHtml(t){
  if(t===null||t===undefined) return "";
  let body="", pill=`<span class="pill">not set up</span>`;
  if(!t.configured||TRAKT_EDIT){
    body=`<p class="sub" style="margin:0 0 4px">Create an API app at <a href="https://trakt.tv/oauth/applications" target="_blank" rel="noopener">trakt.tv/oauth/applications</a>
      (redirect URI <code>urn:ietf:wg:oauth:2.0:oob</code>), then paste its keys.</p>
      <div class="setfields">
        <div><label for="tcid">Client ID</label><input id="tcid" type="password" autocomplete="off" value="${esc((SETTINGS&&SETTINGS.trakt_client_id)||'')}" onfocus="this.type='text'" onblur="this.type='password'" style="min-width:240px"></div>
        <div><label for="tcs">Client secret</label><input id="tcs" type="password" autocomplete="off" value="${esc((SETTINGS&&SETTINGS.trakt_client_secret)||'')}" onfocus="this.type='text'" onblur="this.type='password'" style="min-width:240px"></div>
        <div class="err" id="tkerr"></div>
      </div>
      <div class="setfoot"><button class="sm" onclick="saveTraktKeys()">Save keys</button>${t.configured?`<button class="ghost sm" onclick="TRAKT_EDIT=false;paintTrakt()">Cancel</button>`:""}</div>`;
  } else if(t.pending && !t.pending.error){
    pill=`<span class="pill warn">waiting for approval</span>`;
    body=`<p class="muted" style="margin-top:0">Go to <a href="${esc(t.pending.verification_url)}" target="_blank" rel="noopener">${esc(t.pending.verification_url)}</a> and enter:</p>
      <div class="traktcode">${esc(t.pending.user_code)}</div>
      <p class="hint">Waiting for approval — this updates by itself.</p>
      <div class="row" style="margin-top:8px"><button class="ghost sm" onclick="traktUnlink()">Cancel</button></div>`;
  } else if(t.linked){
    pill=`<span class="pill ok">connected · ${esc(t.trakt_username||"?")}</span>`;
    body=`<p style="margin:4px 0 0">${t.last_sync_at?`<span class="muted">Last sync ${fmtAgo(t.last_sync_at)}</span>`:`<span class="muted">Not synced yet</span>`}${t.syncing?' <span class="muted">· syncing now…</span>':''}</p>
      ${t.note?`<p class="hint">${esc(t.note)}</p>`:''}
      <div class="setfoot"><button class="ghost sm" onclick="traktSyncNow()">Sync now</button>
        <button class="ghost sm" onclick="traktUnlink()">Disconnect</button>
        <button class="ghost sm" onclick="TRAKT_EDIT=true;paintTrakt()">Change keys</button></div>`;
  } else {
    pill=`<span class="pill warn">keys saved · not linked</span>`;
    body=`<p class="muted" style="margin-top:4px">Link your Trakt account with a one-time code.</p>
      ${t.pending&&t.pending.error?`<div class="err">${esc(t.pending.error)}</div>`:''}
      ${t.note?`<p class="hint">${esc(t.note)}</p>`:''}
      <div class="setfoot"><button class="sm" onclick="traktLink()">Connect Trakt</button>
        <button class="ghost sm" onclick="TRAKT_EDIT=true;paintTrakt()">Change keys</button></div>`;
  }
  return `<div class="card" id="traktcard">${cardHead("Trakt","Scrobble what you watch; sync watched history and resume points both ways.",pill)}${body}</div>`;
}
function paintTrakt(){ const el=document.getElementById("traktcard"); if(el) el.outerHTML=traktCardHtml(TRAKT); }
async function saveTraktKeys(){
  const err=document.getElementById("tkerr"); err.textContent="";
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{
      trakt_client_id:document.getElementById("tcid").value.trim(),
      trakt_client_secret:document.getElementById("tcs").value.trim()}}));
    TRAKT_EDIT=false;
    cacheTrakt(await api("/trakt/status"));
    paintTrakt(); toast("Trakt keys saved");
  }catch(e){ err.textContent=e.message; }
}
async function traktLink(){ try{ cacheTrakt(await api("/trakt/link",{method:"POST"})); paintTrakt(); }catch(e){ toast(e.message); } }
async function traktUnlink(){ try{ cacheTrakt(await api("/trakt/link",{method:"DELETE"})); paintTrakt(); toast("Trakt disconnected"); }catch(e){ toast(e.message); } }
async function traktSyncNow(){ try{ cacheTrakt(await api("/trakt/sync",{method:"POST"})); paintTrakt(); toast("Sync started"); }catch(e){ toast(e.message); } }

function playbackProtocolCard(settings,readiness){
  return setCard(`${cardHead("Playback control protocol","Allow compatible clients to report playback and request stream changes.",`<span class="pill">compatibility</span>`)}
      ${togRow("pcpv1","Advertise playback control protocol v1","Applies to new sessions. Quality switching needs this enabled.",settings.playback_control_protocol_v1)}
      <details class="setdetails"><summary>Client readiness</summary><div class="setdetails-body">
      ${devReq(readiness,"playback_control_protocol_v1","clients_report","Client reporters","Only clients observed by this server can be reported here; silent clients remain unknown.")}
      </div></details>
      <div class="err" id="dverr" role="alert"></div>${setCardFoot("savePlaybackCompatibility")}`);
}

function liveHlsRecoveryCard(settings,readiness){
  const enabled=!!settings.vod_live_recovery;
  return setCard(`${cardHead("Sliding Live HLS recovery",
      "Use the bounded growing presentation when immutable VOD cannot serve a title yet.",
      enabled?`<span class="pill ok">enabled</span>`:`<span class="pill">disabled</span>`)}
      ${togRow("dvlr","Enable sliding Live HLS recovery",
        "Applies to new sessions. Titles without a usable VOD index can use a live timeline instead.",enabled)}
      <div class="hint">VOD remains preferred. Live recovery provides a bounded, growing timeline while analysis is pending or unavailable.</div>
      <details class="setdetails"><summary>Recovery diagnostics</summary><div class="setdetails-body">
      ${devReq(readiness,"live_hls_recovery","rolling_contract_built","Bounded sliding contract","Target, scheduler, served window and object grace must be present in this build.")}
      ${devReq(readiness,"live_hls_recovery","vod_coverage_replaces_it","Why recovery is still needed","Recent VOD refusals show which viewers would lose playback with recovery disabled.")}
      ${devReq(readiness,"live_hls_recovery","no_session_bypasses_the_switch","Peer takeover path","A relay takeover can require the existing rolling presentation independently of this fallback choice.")}
      ${devReq(readiness,"live_hls_recovery","rolling_clients_qualified","Physical-client qualification","Apple native HLS, Media3 and hls.js should be checked for startup, long playback, pause and resume.")}
      <p class="devcheck-note">Advisory only. Unmet, unavailable or unobservable rows do not gate this switch. Authorization, exact object ownership and scratch limits still protect each request.</p>
      </div></details><div class="err" id="dvlrerr" role="alert"></div>${setCardFoot("saveLiveHlsRecovery")}`);
}

// Chapter thumbnails. Graduated from Developer to Playback on 2026-09-28.
//
// One ffmpeg seek per chapter, on request, kept under the runtime cache.
// There is no background producer: nothing runs unless a watch page asks
// for that chapter, and the rows below say how much has run. The switch is
// the enable path; off answers the route 404 and the rail shows numbered
// tiles instead of pictures.
function chapterThumbnailsCard(s,readiness){
  const enabled=s.chapter_thumbnails!==false;
  const state=enabled
    ? `<span class="pill" style="color:var(--good);border-color:var(--good)">enabled</span>`
    : `<span class="pill">disabled</span>`;
  return setCard(`${cardHead("Make chapter thumbnails","Extract one small frame per chapter the first time the watch view asks for it, and keep it on this node.",state)}
      ${togRow("chthumb",`Make chapter thumbnails on request`,`Applies to the next thumbnail a watch page asks for. This checkbox is authoritative: nothing below turns it on or off.`,enabled)}
      <div class="hint"><b>This checkbox is the enable path.</b> Off runs no ffmpeg for thumbnails and the chapter rail shows numbered tiles; what is already cached stays on disk and is served again when the switch comes back.</div>
      <details class="setdetails" open><summary>What it needs</summary><div class="setdetails-body">
      ${devReq(readiness,"chapter_thumbnails","chapter_thumbs_ffmpeg","ffmpeg can decode a frame","The configured ffmpeg answered -version at startup. Every thumbnail is one seek into the source and one decoded frame scaled to 320 px, CPU only.")}
      ${devReq(readiness,"chapter_thumbnails","chapter_thumbs_cache_space","The runtime cache has room","Thumbnails are tens of kilobytes each and live under the runtime cache beside the other node-local stores; a full cache fails every write.")}
      ${devReq(readiness,"chapter_thumbnails","chapter_thumbs_work","What this process has extracted","Made, served from cache, failed and running now since this process started, and what the cache holds on disk. At most two extractions run at once, each bounded to 15 seconds.")}
      <p class="devcheck-note">Advisory only: no result disables the switch or overrides your saved choice.</p>
      </div></details>
      <div class="err" id="chthumberr" role="alert"></div>
      ${setCardFoot("saveChapterThumbnails")}`,{id:"chthumbcard"});
}
// Seek bar previews (docs/server/SCRUB-PREVIEWS.md). A permanent choice: the
// pictures cost disk and idle decoding, and an operator may not want either.
function scrubPreviewsCard(s,readiness){
  const enabled=s.scrub_previews!==false;
  const state=enabled
    ? `<span class="pill" style="color:var(--good);border-color:var(--good)">enabled</span>`
    : `<span class="pill">disabled</span>`;
  return setCard(`${cardHead("Show pictures on the seek bar","While nobody is watching, make small pictures of each video so players can show where a scrub will land.",state)}
      ${togRow("scrubprev",`Make seek bar previews`,`Works through the library newest first, and starts with a video someone has opened.`,enabled)}
      <div class="hint">Playback always comes first: the work stops when anyone starts watching. The pictures use at most a tenth of the playback cache. Off makes no more and players show the time alone; pictures already made come back when this is turned on again.</div>
      <details class="setdetails" open><summary>What it needs</summary><div class="setdetails-body">
      ${devReq(readiness,"scrub_previews","scrub_previews_colour","ffmpeg can show HDR in ordinary colours","HDR and Dolby Vision pictures are tone-mapped so they look right on the seek bar. A video this ffmpeg cannot map gets no pictures.")}
      ${devReq(readiness,"scrub_previews","scrub_previews_work","What this server has made","Finished and unfinished videos, the space they use, and what is being made now.")}
      <p class="devcheck-note">Advisory only: no result disables the switch or overrides your saved choice.</p>
      </div></details>
      <div class="err" id="scrubpreverr" role="alert"></div>
      ${setCardFoot("saveScrubPreviews")}`,{id:"scrubprevcard"});
}
// Automatic decode recovery.
//
// An operator's opt-in with advisory evidence. Graduated from Developer to
// Playback → Advanced server delivery on 2026-09-28 (off by default). The retained diagnostic-contract
// coverage still tells an operator how much confidence to place in the
// decision, but it never disables or overrides the switch.
function decodeRecoveryCard(s){
  const q=s.decoder_health_qualification||{};
  // FFmpeg's strings again — a build banner and decoder names.
  const list=v=>`<code>${v&&v.length?v.map(esc).join(" · "):"none"}</code>`;
  const covered=q.covered_paths_v2||q.covered_decoders||[];
  const paths=covered.map(value=>{
    const fields=String(value).split("/");
    return fields.length===3?{value:String(value),codec:fields[0],backend:fields[1]}:null;
  }).filter(Boolean);
  const software=paths.filter(path=>path.backend==="software");
  const hardware=paths.filter(path=>path.backend!=="software");
  const recoverable=hardware.filter(path=>software.some(peer=>peer.codec===path.codec));
  const enabled=!!s.automatic_decoder_recovery;
  const ok=b=>b?"✓":"✗";
  const state=enabled
    ? `<span class="pill" style="color:var(--good);border-color:var(--good)">enabled</span>`
    : `<span class="pill">disabled</span>`;
  return setCard(`${cardHead("Automatic decode recovery","Retry a failed hardware decode in software while keeping the hardware encoder. Recovery increases CPU use and prevents a reopen loop.",state)}
      ${togRow("adr",`Enable automatic decoder recovery`,`Applies immediately to new producer attempts. This checkbox is authoritative: missing measurements or retained contracts never turn it back off.`,enabled)}
      <div class="hint"><b>This checkbox is the enable path.</b> The checks below are advisory only. With incomplete coverage, the server uses its bounded selected-stream diagnostic matcher and never treats that best-effort observation as permission to reuse an artifact.</div>
      <details class="setdetails"><summary>Recovery limits and diagnostic evidence</summary><div class="setdetails-body">
      <h2 class="section">Safety evidence and current state</h2>
      <div class="tog"><span>${ok(!!q.measured_build)} This node measured its own FFmpeg<small>${q.measured_build?`<code>${esc(q.measured_build)}</code>`:"Not measured. Recovery can still be enabled; diagnostics use the selected input and stream without claiming build-qualified evidence."}</small></span></div>
      <div class="tog"><span>${ok(software.length>0)} A retained contract covers this build's software decoders<small>${list(software.map(path=>path.value))}<br>A covered software path increases confidence in the successor; absence is advisory and does not block the switch.</small></span></div>
      <div class="tog"><span>${ok(recoverable.length>0)} The same codec has covered hardware and software paths<small>${list(recoverable.map(path=>path.value))}<br>${recoverable.length?"Each listed hardware path has a covered software alternate for the same codec.":"No matched retained pair exists yet. Recovery remains available when explicitly enabled, using best-effort selected-stream diagnostics; this row records the missing fleet evidence."}</small></span></div>
      <div class="tog"><span>The session carries a durable recovery budget<small>Cluster sessions do. A legacy process-local start, a relayed worker start, and any session predating the recovery epoch keep the older in-process limit — one recovery per <i>session</i> rather than one per playback, which a reopen resets.</small></span></div>
      <h2 class="section">What it costs when it does fire</h2>
      <div class="hint"><b>One recovery per playback, and it is never given back.</b> The budget is durable and keyed by the playback, so a reopen, a seek or a track change does not buy another. A playback that has spent it is told its source did not decode — a permanent answer the client shows once, rather than an impermanent one it will follow forever. Two paths give a budget up without using it, both on purpose: an executor cancelled mid-install, and a node that cannot read the budget. Each costs that playback its automatic recovery and nothing else.</div>
      <div class="hint">The successor keeps the hardware encoder and its slot; what grows is the CPU the pipeline spends decoding. That difference has to be available on the node at the moment of the recovery, and a recovery that cannot get it fails rather than waiting on a viewer's behalf indefinitely.</div>
      </div></details>
      <div class="err" id="adrerr" role="alert"></div>
      ${setCardFoot("saveAutomaticDecoderRecovery")}`,{id:"drcard"});
}
// Verified decode artifacts. Graduated from Developer to Playback → Advanced
// server delivery on 2026-09-28 (off by default).
//
// This control changes the identity of each covered decode path. Existing
// transcodes on that path become unreachable and are made again; uncovered
// paths do not move. Its prerequisites are node-measurable, so show them as
// advice rather than asking the operator to infer them or disabling the switch.
function verifiedDecodeCard(s){
  const q=s.decoder_health_qualification||{};
  const policyEnabled=q.policy_enabled===undefined?!!q.enforcing:!!q.policy_enabled;
  const measuredPaths=q.measured_paths_v2||q.measured_decoders||[];
  const coveredPaths=q.covered_paths_v2||q.covered_decoders||[];
  const pill=q.pending_restart
    ? `<span class="pill warn">Saved · restart to apply</span>`
    : (policyEnabled
        ? `<span class="pill">Enabled · covered paths</span>`
        : (s.decoder_health_qualified_artifacts
            ? `<span class="pill warn">Saved · restart to apply</span>`
            : `<span class="pill">Off</span>`));
  // Everything below comes from FFmpeg — a version banner and decoder names —
  // so it is somebody else's string in this page's markup.
  const list=v=>`<code>${v&&v.length?v.map(esc).join(" · "):"none"}</code>`;
  const ok=b=>b?"✓":"✗";
  const checks=`
      <h2 class="section">What this node measured</h2>
      <div class="tog"><span>${ok(!!q.measured_build)} This node measured its own FFmpeg<small>${q.measured_build?`<code>${esc(q.measured_build)}</code>`:"Not measured. Nothing this build prints can be matched to a contract, so nothing it prints is evidence."}</small></span></div>
      <div class="tog"><span>${ok(measuredPaths.length>0)} The startup probe named the decode paths this build selects<small>${list(measuredPaths)}<br>Current responses use <code>codec/backend/decoder</code>; older nodes report software-only <code>codec/decoder</code> pairs. Hardware appears only when FFmpeg positively confirms it used the requested backend. FFmpeg can drop every frame of a file and still exit successfully, so a clean exit is not evidence.</small></span></div>
      <div class="tog"><span>${ok(coveredPaths.length>0)} A retained diagnostic contract covers this build<small>${list(coveredPaths)}<br>Covered means covered as this node runs it: the same binary, backend, decoder, and qualified log flags. A contract qualified under different flags or a different backend describes a different log.</small></span></div>`;
  const refusal=q.explanation
    ? `<div class="hint"><b>Coverage advisory:</b> ${esc(q.explanation)}</div>`
    : "";
  // Conditional, because a node with no covered path pays no cache rename yet.
  // The setting is still enabled; this is a cost projection, not a gate.
  const cost=q.eligible
    ? `<div class="hint"><b>This node has covered decode paths, so enabling the policy renames cached transcodes that use those paths.</b> A covered path's identity includes whether its producer health was verified, so its existing cache becomes unreachable and affected titles are transcoded again on next demand. Turning the policy off later makes those paths pay the same rename a second time. Nothing is deleted; old generations age out of the cache like any other unused generation. Newly covered paths rotate when their contracts arrive. Apply it when the node is not busy.</div>`
    : `<div class="hint"><b>No measured path can produce a verified artifact today.</b> You may still enable the policy; it remains advisory and uncovered paths keep their current cache identity. As contracts are added, each newly covered path begins using the verified identity and pays its cache rename then.</div>`;
  const applies=q.pending_restart
    ? `<div class="hint"><b>Saved, and not yet in force.</b> This node applies the request when it next starts. Qualification is part of each covered path's cache key, so applying it while sessions are running could move an affected key space under work already in flight.</div>`
    : `<div class="hint">The request takes effect when this node next starts and is stored regardless of readiness. Each exact decode path uses it only when that path has one unique covering contract; uncovered or ambiguous paths keep serving under their present identity.</div>`;
  return setCard(`${cardHead("Verified decode artifacts","Require evidence of a clean decode before reusing transcodes on covered paths.",pill)}
      ${togRow("dhqa",`Require a producer health receipt`,"Enables the path-scoped verified policy on the next start. Readiness checks are advisory and never disable this control.",s.decoder_health_qualified_artifacts)}
      <div class="hint">Applies after a server restart. Covered paths use a new cache identity, so affected titles may need transcoding again.</div>
      <details class="setdetails"><summary>Cache impact and diagnostic evidence</summary><div class="setdetails-body">
      ${cost}${checks}${refusal}${applies}
      </div></details>
      <div class="err" id="dhqerr" role="alert"></div>
      ${setCardFoot("saveVerifiedDecode")}`,{id:"vdcard"});
}

// Encoder rate control. The stored request is tri-state: unset (each encoder
// family's measured code default applies), or an explicit bitrate / quality
// choice that stays put if a family default later changes. The server reports
// unset as null and the default it resolves to separately; this card must
// round-trip null as null. Writing the displayed default back as "bitrate"
// was how a cluster ended up pinned to an explicit bitrate nobody chose.
//
// The quality value is sent only with an explicit Quality mode. It changes
// nothing effective under Bitrate or Default, but it is part of the
// speculative queue's policy key, so a stray value there would cancel queued
// background transcodes cluster-wide for no change in output.
function rateControlRequest(mode,quality){
  const m=String(mode==null?"":mode).trim();
  const q=m==="quality"?String(quality==null?"":quality).trim():"";
  return {transcode_rate_mode:m===""?null:m,transcode_quality:q===""?null:Number(q)};
}
function rateControlModeChanged(select){
  const input=/** @type {HTMLInputElement|null} */(document.getElementById("prq"));
  if(!input) return;
  const quality=select.value==="quality";
  input.disabled=!quality;
  if(!quality) input.value="";
}
function rateControlCard(s){
  const mode=s.transcode_rate_mode==null?"":String(s.transcode_rate_mode);
  const family=s.transcode_rate_mode_default_encoder||"this encoder";
  const familyMode=s.transcode_rate_mode_default||"bitrate";
  const qualityMode=mode==="quality";
  const quality=!qualityMode||s.transcode_quality==null?"":String(s.transcode_quality);
  const qualityDefault=s.transcode_quality_default==null?"family default":`family default (${s.transcode_quality_default})`;
  const opt=(value,label)=>`<option value="${value}" ${mode===value?"selected":""}>${esc(label)}</option>`;
  return setCard(`${cardHead("Encoder rate control","Server encoding · Applies to new transcodes. Default follows each encoder family's measured choice; an explicit choice stays put if a default changes.")}
      <div class="setfields">
        <div><label for="prc">Rate control</label><select id="prc" style="min-width:260px" onchange="rateControlModeChanged(this)">
          ${opt("",`Default (per encoder) — on this node, ${family} uses ${familyMode}`)}
          ${opt("bitrate","Bitrate — fixed target")}
          ${opt("quality","Quality — constant quality, capped")}</select></div>
        <div><label for="prq">Quality value</label><input id="prq" type="number" min="0" max="255" step="1" placeholder="${esc(qualityDefault)}" value="${esc(quality)}"${qualityMode?"":" disabled"}></div>
      </div>
      <div class="hint">The quality value applies only to Quality. Switching a family to or from Quality, or changing its quality value, moves the cache identity of its transcodes, so those titles are encoded again on next demand; clearing an explicit Bitrate to a Default that is also bitrate moves nothing. A quality request is tested on this node's encoder before it is saved; a driver that refuses it keeps bitrate.</div>
      <div class="err" id="rcerr" role="alert"></div>
      ${setCardFoot("saveRateControl")}`,{id:"rccard"});
}
async function saveRateControl(btn){
  const err=document.getElementById("rcerr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    const mode=/** @type {HTMLSelectElement} */(document.getElementById("prc"));
    const quality=/** @type {HTMLInputElement} */(document.getElementById("prq"));
    const saved=await api("/settings",{method:"PUT",body:rateControlRequest(mode.value,quality.value)});
    cacheSettings(saved);
    toast("Rate control saved"); if(btn) setCardSaved(btn);
    // Re-render this card from the response: the server's answer, including
    // the default it resolves an unset request to, is what is in force.
    const card=document.getElementById("rccard");
    if(card) card.outerHTML=rateControlCard(saved);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}

// Prepared quality handoff (server switch and this browser's second player)
// and the PGS overlay graduated from Developer on 2026-10-10.
function setPreparedHandoff(on){
  setPreparedHandoffEnabled(!!on);
  // Honest about when: the capability is read on every exchange and the server
  // keeps the newest document it was sent, so this reaches it on the next
  // exchange of whatever is playing — not at the next stream.
  toast(on
    ?"This browser now offers prepared handoff — from the next control exchange"
    :"Prepared handoff switched off for this browser");
}
function preparedQualityCard(settings,readiness){
  return setCard(`${cardHead("Quality switching","Prepare the next stream before replacing the one you are watching.",`<span class="pill" id="pqhstate">${settings.prepared_quality_handoff?"Enabled":"Disabled"}</span>`)}
      ${togRow("pqh",`Prepare quality changes`,`Uses a second player and temporary server capacity to reduce interruptions. Applies after saving to the next eligible quality change.`,settings.prepared_quality_handoff)}
      <div class="hint">On by default. This saved switch is authoritative; readiness is advisory and never overrides your choice. Each browser and device can still opt out of holding a second player.</div>
      <details class="setdetails"><summary>Readiness and device qualification</summary><div class="setdetails-body">
      <p class="hint">These readings describe this server. Missing evidence does not disable the setting.</p>
      <h3 class="devcheck-group">Server readiness</h3>
      ${devStaticReq("Control protocol",settings.playback_control_protocol_v1?"met":"not met","Enable protocol advertisement in Playback → Advanced server delivery for new sessions. An existing session without the control block cannot prepare a replacement.",settings.playback_control_protocol_v1?"ok":"warn")}
      ${devReq(readiness,"prepared_quality_handoff","server_preparation_is_real","Server preparation","The server must reserve capacity, warm the unpublished replacement, and release both the worker and capacity slot on cancellation.")}
      ${devStaticReq("Throughput measurement","supported","Client and server reporting exists. This is implementation support, not proof that a particular session has enough measured throughput.","")}
      <h3 class="devcheck-group">Device qualification</h3>
      ${devReq(readiness,"prepared_quality_handoff","client_two_player_handoff","Client handoff","Apple, Android, and web contain the adapter. Physical-device evidence must still demonstrate aligned playback and a visible first frame.")}
      ${devReq(readiness,"prepared_quality_handoff","fleet_receipt","Fleet observation","Consecutive physical-client handoffs, stable memory, and measured fallback interruption improve confidence; they do not unlock or block the switch.")}
      <p class="devcheck-note">Missing qualification does not disable the feature or override the saved choice. A failed preparation falls back to reopening the stream.</p>
      </div></details><div class="err" id="pqherr" role="alert"></div>
      ${setCardFoot("savePreparedQuality")}`);
}
// This browser's half of prepared quality handoff: whether it advertises a
// second player. Saved locally on change; the server switch above decides
// whether any client is offered a prepared replacement at all.
function preparedHandoffBrowserCard(){
  return setCard(`${cardHead("Second player in this browser","Advertise this browser's ability to prepare a replacement stream.",`<span class="pill acc">this browser</span>`)}
      ${togRow("pdp","Allow a second player","Uses additional device memory and decoder capacity. Saved automatically in this browser; the next reporter exchange sends the change.",preparedHandoffEnabled(),'onchange="setPreparedHandoff(this.checked)"')}
      <div class="hint">A failed preparation falls back to reopening the stream. Prepare quality changes must also be on for the server.</div>
      ${directedChangeRows()}`,{local:true});
}
// Advisory rows about the last directed quality change, inside the card that
// already exists. Paul's standing rule: features are not gated in code, so
// nothing here is read by anything that decides anything -- it is a window
// onto state the player keeps regardless.
//
// Empty when there is no player and no history, which is what the settings
// page looks like at rest. The rows appear only once there is something true
// to say about a change that actually happened.
function directedChangeRows(){
  const p=PLAYER;
  if(!p) return "";
  const change=p.directedChange;
  const outcome=change&&change.outcome;
  const said={committed:"committed",declined:"declined",timed_out:"timed out",
    failed:"fell back",superseded:"superseded"}[outcome]||null;
  const outcomeText=!change ? "no directed change yet"
    : said==null ? "waiting for an offer"
    : outcome==="committed"&&Number.isFinite(change.detail)
      ? `committed ${Math.round(change.detail)} ms` : said;
  const preparation=p.controlLastPreparation||"not reported";
  const requested=p.autoRequestedHeight>0?`${Math.round(p.autoRequestedHeight)}p`:"none";
  const delivered=p.autoHeight>0?`${Math.round(p.autoHeight)}p`:"unknown";
  if(!change&&!p.controlLastPreparation&&!(p.autoRequestedHeight>0)&&!(p.autoHeight>0))
    return "";
  return `<details class="setdetails"><summary>Last quality change</summary><div class="setdetails-body">
    ${devStaticReq("Outcome",esc(outcomeText),
      "What became of the most recent directed quality change in this player.")}
    ${devStaticReq("Server preparation",esc(String(preparation)),
      "The server's own last word on staging a successor for this session. An absent value means a relay peer that does not evaluate it, which is never a refusal.")}
    ${devStaticReq("Auto rung",`${esc(requested)} &rarr; ${esc(delivered)}`,
      "Requested by this browser's automatic controller, then delivered by the server. They are deliberately separate readings.")}
    <p class="devcheck-note">Advisory only. Nothing on these rows enables, disables or blocks a quality change.</p>
    </div></details>${preparedSwitchRows(p)}`;
}
// M3's rows, and the one measurement this client does not take.
//
// The first three are what the last prepared commit in this player measured.
// The enable section below them says what an audible-seam probe would need and
// whether each condition is met -- and every answer is "no", which is why the
// probe is not built. It is advisory in the strict sense: there is no switch
// here, nothing reads these back, and the prepared handoff is unaffected by
// every word of it.
function preparedSwitchRows(p){
  if(!p||!p.switchCommit) return "";
  const ledger=preparedSwitchLedger(p);
  return `<details class="setdetails"><summary>Measuring the last switch</summary><div class="setdetails-body">
    ${devStaticReq("Frames at the switch",esc(String(ledger.frames)),
      "Dropped frames on the predecessor over the two seconds before the commit plus the successor over the two seconds after, and how much of that window was sampled.")}
    ${devStaticReq("Tap to new quality",esc(String(ledger.visible)),
      "From the viewer's tap to the successor's first frame. Reported, never judged.")}
    ${devStaticReq("Audio at the switch",esc(String(ledger.audio)),"")}
    <p class="devcheck-note">An audible-seam probe would need all three of the following. None of them hold, so it is not built \u2014 and this section blocks nothing, because there is nothing here to enable.</p>
    ${preparedSwitchAudioEnable().map(([title,detail,met])=>
      devStaticReq(esc(title),met?"Met":"Not met",esc(detail),met?"ok":"")).join("")}
    <p class="devcheck-note">Advisory only. Instrumentation never gates a quality change, and an unmeasurable row is never read as a failure.</p>
    </div></details>`;
}
async function savePreparedQuality(btn){
  const err=document.getElementById("pqherr"); err.textContent="";
  const card=btn&&btn.closest?btn.closest(".setcard"):null;
  const revision=Number(card&&card.dataset?card.dataset.revision||0:0);
  const requested=document.getElementById("pqh").checked;
  if(btn) btn.disabled=true;
  try{
    const saved=cacheSettings(await api("/settings",{method:"PUT",body:{
      prepared_quality_handoff:requested}}));
    // The input remains editable while the request is in flight. A later
    // change is a new draft: keep it visible and dirty instead of overwriting
    // it with the older response and claiming the newer choice was saved.
    const currentRevision=Number(card&&card.dataset?card.dataset.revision||0:0);
    if(card&&!card.isConnected) return true;
    if(card&&card.isConnected&&currentRevision!==revision){
      toast("Earlier quality change saved; newer edit remains unsaved");
      return true;
    }
    const toggle=document.getElementById("pqh");
    if(toggle) toggle.checked=!!saved.prepared_quality_handoff;
    const state=document.getElementById("pqhstate");
    if(state) state.textContent=saved.prepared_quality_handoff?"Enabled":"Disabled";
    toast("Quality switching saved"); if(btn) setCardSaved(btn);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}
function pgsOverlayCard(s,readiness){
  const enabled=!!s.pgs_overlay;
  const state=enabled
    ? `<span class="pill" style="color:var(--good);border-color:var(--good)">enabled</span>`
    : `<span class="pill">disabled</span>`;
  return setCard(`${cardHead("Serve PGS subtitles as an overlay","Give capable clients a bitmap subtitle overlay while keeping the video in its original grade.",state)}
      ${togRow("pgsoverlay",`Serve PGS subtitles as an overlay`,`Applies immediately to new playback requests on every node. Only clients that advertise pgs-v1 receive an overlay.`,enabled)}
      <div class="hint">Off burns PGS subtitles into the picture as before. If a client draws overlay cues wrongly, turn this off here; no restart is needed.</div>
      <details class="setdetails"><summary>Readiness and device qualification</summary><div class="setdetails-body">
      ${devReq(readiness,"pgs_overlay","clients_render_overlays","A client renders pgs-v1","A served manifest proves a client requested an overlay, not that it drew the cues correctly.")}
      ${devReq(readiness,"pgs_overlay","overlay_acceptance","Physical-client acceptance","Confirm cue timing, placement and seeking on Android and Apple hardware while video remains HDR or Dolby Vision.")}
      <p class="devcheck-note">These observations are advisory. The saved switch remains authoritative.</p>
      </div></details>
      <div class="err" id="pgsoverlayerr" role="alert"></div>
      ${setCardFoot("savePgsOverlay")}`,{id:"pgsoverlaycard"});
}
async function savePgsOverlay(btn){
  const err=document.getElementById("pgsoverlayerr"); err.textContent="";
  if(btn) btn.disabled=true;
  try{
    const saved=await api("/settings",{method:"PUT",body:{
      pgs_overlay:(/** @type {HTMLInputElement} */ (document.getElementById("pgsoverlay"))).checked}});
    cacheSettings(saved);
    toast("PGS overlay setting saved"); if(btn) setCardSaved(btn);
    const card=document.getElementById("pgsoverlaycard");
    if(card) card.outerHTML=pgsOverlayCard(saved,DEVELOPER_READINESS);
  }catch(e){ err.textContent=e.message; if(btn) btn.disabled=false; }
}

// Synthetic clip generated by scripts/generate-hdr-peak-pattern (BT.2020 PQ,
// Main10 hvc1, limited range; no copyrighted or externally sourced media).
const HDR_PEAK_PATTERN_URI="data:video/mp4;base64,AAAAHGZ0eXBpc29tAAACAGlzb21pc28ybXA0MQAADORtb292AAAAbG12aGQAAAAAAAAAAAAAAAAAAAPoAAAH0AABAAABAAAAAAAAAAAAAAAAAQAAAAAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACAAAMM3RyYWsAAABcdGtoZAAAAAMAAAAAAAAAAAAAAAEAAAAAAAAH0AAAAAAAAAAAAAAAAAAAAAAAAQAAAAAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAEAAAAAFAAAAAQAAAAAAACRlZHRzAAAAHGVsc3QAAAAAAAAAAQAAB9AAAAAAAAEAAAAAC6ttZGlhAAAAIG1kaGQAAAAAAAAAAAAAAAAAAEAAAACAAFXEAAAAAAAtaGRscgAAAAAAAAAAdmlkZQAAAAAAAAAAAAAAAFZpZGVvSGFuZGxlcgAAAAtWbWluZgAAABR2bWhkAAAAAQAAAAAAAAAAAAAAJGRpbmYAAAAcZHJlZgAAAAAAAAABAAAADHVybCAAAAABAAALFnN0YmwAAAqWc3RzZAAAAAAAAAABAAAKhmh2YzEAAAAAAAAAAQAAAAAAAAAAAAAAAAAAAAAFAAEAAEgAAABIAAAAAAAAAAEMTGF2YyBsaWJ4MjY1AAAAAAAAAAAAAAAAAAAAAAAAAAAY//8AAAn/aHZjQwECIAAAAJAAAAAAAP/wAPz9+voAAA8EoAABABhAAQwB//8CIAAAAwCQAAADAAADAP+VmAmhAAEALUIBAQIgAAADAJAAAAMAAAMA/6ACgIBATZZWaSTK5qEiASCAAAADAIAAAAMAhKIAAQAGRAHBcakSJwADAAlOAZAED6AAAIAAHk4BiRghNJuqGZYI/IpIOQg9E0BCAmJaAAADAAAygAlWTgEF////////////USyi3gm1F0fbu1Wk/n/C/E54MjY1IChidWlsZCAyMjQpIC0gNC40OltNYWMgT1MgWF1bY2xhbmcgMjEuMC4wXVs2NCBiaXRdIDEwYml0IC0gSC4yNjUvSEVWQyBjb2RlYyAtIENvcHlyaWdodCAyMDEzLTIwMTggKGMpIE11bHRpY29yZXdhcmUsIEluYyAtIGh0dHA6Ly94MjY1Lm9yZyAtIG9wdGlvbnM6IGNwdWlkPTk4IGZyYW1lLXRocmVhZHM9MSBudW1hLXBvb2xzPW5vbmUgbm8td3BwIG5vLXBtb2RlIG5vLXBtZSBuby1wc25yIG5vLXNzaW0gbG9nLWxldmVsPTAgYml0ZGVwdGg9MTAgaW5wdXQtY3NwPTEgZnBzPTEvMSBpbnB1dC1yZXM9MTI4MHgyNTYgaW50ZXJsYWNlPTAgdG90YWwtZnJhbWVzPTAgbGV2ZWwtaWRjPTAgaGlnaC10aWVyPTEgdWhkLWJkPTAgcmVmPTMgbm8tYWxsb3ctbm9uLWNvbmZvcm1hbmNlIHJlcGVhdC1oZWFkZXJzIGFubmV4YiBuby1hdWQgbm8tZW9iIG5vLWVvcyBuby1ocmQgaW5mbyBoYXNoPTAgdGVtcG9yYWwtbGF5ZXJzPTAgb3Blbi1nb3AgbWluLWtleWludD0xIGtleWludD0yNTAgZ29wLWxvb2thaGVhZD0wIGJmcmFtZXM9NCBiLWFkYXB0PTIgYi1weXJhbWlkIGJmcmFtZS1iaWFzPTAgcmMtbG9va2FoZWFkPTIwIGxvb2thaGVhZC1zbGljZXM9MCBzY2VuZWN1dD00MCBuby1oaXN0LXNjZW5lY3V0IHJhZGw9MCBuby1zcGxpY2Ugbm8taW50cmEtcmVmcmVzaCBjdHU9NjQgbWluLWN1LXNpemU9OCBuby1yZWN0IG5vLWFtcCBtYXgtdHUtc2l6ZT0zMiB0dS1pbnRlci1kZXB0aD0xIHR1LWludHJhLWRlcHRoPTEgbGltaXQtdHU9MCByZG9xLWxldmVsPTAgZHluYW1pYy1yZD0wLjAwIG5vLXNzaW0tcmQgc2lnbmhpZGUgbm8tdHNraXAgbnItaW50cmE9MCBuci1pbnRlcj0wIG5vLWNvbnN0cmFpbmVkLWludHJhIHN0cm9uZy1pbnRyYS1zbW9vdGhpbmcgbWF4LW1lcmdlPTMgbGltaXQtcmVmcz0xIG5vLWxpbWl0LW1vZGVzIG1lPTEgc3VibWU9MiBtZXJhbmdlPTU3IHRlbXBvcmFsLW12cCBuby1mcmFtZS1kdXAgbm8taG1lIHdlaWdodHAgbm8td2VpZ2h0YiBuby1hbmFseXplLXNyYy1waWNzIGRlYmxvY2s9MDowIHNhbyBuby1zYW8tbm9uLWRlYmxvY2sgcmQ9MyBzZWxlY3RpdmUtc2FvPTQgZWFybHktc2tpcCByc2tpcCBuby1mYXN0LWludHJhIG5vLWludHJhLTY0eDY0IG5vLXRza2lwLWZhc3Qgbm8tY3UtbG9zc2xlc3MgYi1pbnRyYSBuby1tbC1jdHUtcHJlZCBuby1zcGxpdHJkLXNraXAgcmRwZW5hbHR5PTAgcHN5LXJkPTIuMDAgcHN5LXJkb3E9MC4wMCBuby1yZC1yZWZpbmUgbG9zc2xlc3MgY2JxcG9mZnM9MCBjcnFwb2Zmcz0wIHJjPWNxcCBxcD00IGlwcmF0aW89MS40MCBwYnJhdGlvPTEuMzAgYXEtbW9kZT0wIGFxLXN0cmVuZ3RoPTAuMDAgbm8tY3V0cmVlIHpvbmUtY291bnQ9MCBuby1zdHJpY3QtY2JyIHFnLXNpemU9NjQgbm8tcmMtZ3JhaW4gcXBtYXg9NjkgcXBtaW49MCBuby1jb25zdC12YnYgc2FyPTAgb3ZlcnNjYW49MCB2aWRlb2Zvcm1hdD01IHJhbmdlPTAgY29sb3JwcmltPTkgdHJhbnNmZXI9MTYgY29sb3JtYXRyaXg9OSBjaHJvbWFsb2M9MCBkaXNwbGF5LXdpbmRvdz0wIG1hc3Rlci1kaXNwbGF5PUcoODUwMCwzOTg1MClCKDY1NTAsMjMwMClSKDM1NDAwLDE0NjAwKVdQKDE1NjM1LDE2NDUwKUwoNDAwMDAwMDAsNTApIGNsbD00MDAwLDAgbWluLWx1bWE9MCBtYXgtbHVtYT0xMDIzIGxvZzItbWF4LXBvYy1sc2I9OCB2dWktdGltaW5nLWluZm8gdnVpLWhyZC1pbmZvIHNsaWNlcz0xIG5vLW9wdC1xcC1wcHMgbm8tb3B0LXJlZi1saXN0LWxlbmd0aC1wcHMgbm8tbXVsdGktcGFzcy1vcHQtcnBzIHNjZW5lY3V0LWJpYXM9MC4wNSBuby1vcHQtY3UtZGVsdGEtcXAgbm8tYXEtbW90aW9uIGhkcjEwIG5vLWhkcjEwLW9wdCBuby1kaGRyMTAtb3B0IG5vLWlkci1yZWNvdmVyeS1zZWkgYW5hbHlzaXMtcmV1c2UtbGV2ZWw9MCBhbmFseXNpcy1zYXZlLXJldXNlLWxldmVsPTAgYW5hbHlzaXMtbG9hZC1yZXVzZS1sZXZlbD0wIHNjYWxlLWZhY3Rvcj0wIHJlZmluZS1pbnRyYT0wIHJlZmluZS1pbnRlcj0wIHJlZmluZS1tdj0xIHJlZmluZS1jdHUtZGlzdG9ydGlvbj0wIG5vLWxpbWl0LXNhbyBjdHUtaW5mbz0wIG5vLWxvd3Bhc3MtZGN0IHJlZmluZS1hbmFseXNpcy10eXBlPTAgY29weS1waWM9MSBtYXgtYXVzaXplLWZhY3Rvcj0xLjAgbm8tc2VpLXVkdS1yYXcgbm8tZHluYW1pYy1yZWZpbmUgbm8tc2luZ2xlLXNlaSBuby1oZXZjLWFxIG5vLXN2dCBuby1maWVsZCBxcC1hZGFwdGF0aW9uLXJhbmdlPTEuMDAgc2NlbmVjdXQtYXdhcmUtcXA9MGNvbmZvcm1hbmNlLXdpbmRvdy1vZmZzZXRzIHJpZ2h0PTAgYm90dG9tPTAgZGVjb2Rlci1tYXgtcmF0ZT0wIG5vLXZidi1saXZlLW11bHRpLXBhc3Mgbm8tbWNzdGYgbm8tc2JyYyBuby1mcmFtZS1yY4AAAAAKZmllbAEAAAAAE2NvbHJuY2x4AAkAEAAJAAAAABRidHJ0AAAAAAABASgAAAAAAAAAGHN0dHMAAAAAAAAAAQAAAAIAAEAAAAAAFHN0c3MAAAAAAAAAAQAAAAEAAAAcc3RzYwAAAAAAAAABAAAAAQAAAAIAAAABAAAAHHN0c3oAAAAAAAAAAAAAAAIAAEAhAAAAKQAAABRzdGNvAAAAAAAAAAEAAA0QAAAAPXVkdGEAAAA1bWV0YQAAAAAAAAAhaGRscgAAAAAAAAAAbWRpcmFwcGwAAAAAAAAAAAAAAAAIaWxzdAAAAAhmcmVlAABAUm1kYXQAAAAJTgGQBA+gAACAAAAAHk4BiRghNJuqGZYI/IpIOQg9E0BCAmJaAAADAAAygAAACVZOAQX///////////9RLKLeCbUXR9u7VaT+f8L8TngyNjUgKGJ1aWxkIDIyNCkgLSA0LjQ6W01hYyBPUyBYXVtjbGFuZyAyMS4wLjBdWzY0IGJpdF0gMTBiaXQgLSBILjI2NS9IRVZDIGNvZGVjIC0gQ29weXJpZ2h0IDIwMTMtMjAxOCAoYykgTXVsdGljb3Jld2FyZSwgSW5jIC0gaHR0cDovL3gyNjUub3JnIC0gb3B0aW9uczogY3B1aWQ9OTggZnJhbWUtdGhyZWFkcz0xIG51bWEtcG9vbHM9bm9uZSBuby13cHAgbm8tcG1vZGUgbm8tcG1lIG5vLXBzbnIgbm8tc3NpbSBsb2ctbGV2ZWw9MCBiaXRkZXB0aD0xMCBpbnB1dC1jc3A9MSBmcHM9MS8xIGlucHV0LXJlcz0xMjgweDI1NiBpbnRlcmxhY2U9MCB0b3RhbC1mcmFtZXM9MCBsZXZlbC1pZGM9MCBoaWdoLXRpZXI9MSB1aGQtYmQ9MCByZWY9MyBuby1hbGxvdy1ub24tY29uZm9ybWFuY2UgcmVwZWF0LWhlYWRlcnMgYW5uZXhiIG5vLWF1ZCBuby1lb2Igbm8tZW9zIG5vLWhyZCBpbmZvIGhhc2g9MCB0ZW1wb3JhbC1sYXllcnM9MCBvcGVuLWdvcCBtaW4ta2V5aW50PTEga2V5aW50PTI1MCBnb3AtbG9va2FoZWFkPTAgYmZyYW1lcz00IGItYWRhcHQ9MiBiLXB5cmFtaWQgYmZyYW1lLWJpYXM9MCByYy1sb29rYWhlYWQ9MjAgbG9va2FoZWFkLXNsaWNlcz0wIHNjZW5lY3V0PTQwIG5vLWhpc3Qtc2NlbmVjdXQgcmFkbD0wIG5vLXNwbGljZSBuby1pbnRyYS1yZWZyZXNoIGN0dT02NCBtaW4tY3Utc2l6ZT04IG5vLXJlY3Qgbm8tYW1wIG1heC10dS1zaXplPTMyIHR1LWludGVyLWRlcHRoPTEgdHUtaW50cmEtZGVwdGg9MSBsaW1pdC10dT0wIHJkb3EtbGV2ZWw9MCBkeW5hbWljLXJkPTAuMDAgbm8tc3NpbS1yZCBzaWduaGlkZSBuby10c2tpcCBuci1pbnRyYT0wIG5yLWludGVyPTAgbm8tY29uc3RyYWluZWQtaW50cmEgc3Ryb25nLWludHJhLXNtb290aGluZyBtYXgtbWVyZ2U9MyBsaW1pdC1yZWZzPTEgbm8tbGltaXQtbW9kZXMgbWU9MSBzdWJtZT0yIG1lcmFuZ2U9NTcgdGVtcG9yYWwtbXZwIG5vLWZyYW1lLWR1cCBuby1obWUgd2VpZ2h0cCBuby13ZWlnaHRiIG5vLWFuYWx5emUtc3JjLXBpY3MgZGVibG9jaz0wOjAgc2FvIG5vLXNhby1ub24tZGVibG9jayByZD0zIHNlbGVjdGl2ZS1zYW89NCBlYXJseS1za2lwIHJza2lwIG5vLWZhc3QtaW50cmEgbm8taW50cmEtNjR4NjQgbm8tdHNraXAtZmFzdCBuby1jdS1sb3NzbGVzcyBiLWludHJhIG5vLW1sLWN0dS1wcmVkIG5vLXNwbGl0cmQtc2tpcCByZHBlbmFsdHk9MCBwc3ktcmQ9Mi4wMCBwc3ktcmRvcT0wLjAwIG5vLXJkLXJlZmluZSBsb3NzbGVzcyBjYnFwb2Zmcz0wIGNycXBvZmZzPTAgcmM9Y3FwIHFwPTQgaXByYXRpbz0xLjQwIHBicmF0aW89MS4zMCBhcS1tb2RlPTAgYXEtc3RyZW5ndGg9MC4wMCBuby1jdXRyZWUgem9uZS1jb3VudD0wIG5vLXN0cmljdC1jYnIgcWctc2l6ZT02NCBuby1yYy1ncmFpbiBxcG1heD02OSBxcG1pbj0wIG5vLWNvbnN0LXZidiBzYXI9MCBvdmVyc2Nhbj0wIHZpZGVvZm9ybWF0PTUgcmFuZ2U9MCBjb2xvcnByaW09OSB0cmFuc2Zlcj0xNiBjb2xvcm1hdHJpeD05IGNocm9tYWxvYz0wIGRpc3BsYXktd2luZG93PTAgbWFzdGVyLWRpc3BsYXk9Ryg4NTAwLDM5ODUwKUIoNjU1MCwyMzAwKVIoMzU0MDAsMTQ2MDApV1AoMTU2MzUsMTY0NTApTCg0MDAwMDAwMCw1MCkgY2xsPTQwMDAsMCBtaW4tbHVtYT0wIG1heC1sdW1hPTEwMjMgbG9nMi1tYXgtcG9jLWxzYj04IHZ1aS10aW1pbmctaW5mbyB2dWktaHJkLWluZm8gc2xpY2VzPTEgbm8tb3B0LXFwLXBwcyBuby1vcHQtcmVmLWxpc3QtbGVuZ3RoLXBwcyBuby1tdWx0aS1wYXNzLW9wdC1ycHMgc2NlbmVjdXQtYmlhcz0wLjA1IG5vLW9wdC1jdS1kZWx0YS1xcCBuby1hcS1tb3Rpb24gaGRyMTAgbm8taGRyMTAtb3B0IG5vLWRoZHIxMC1vcHQgbm8taWRyLXJlY292ZXJ5LXNlaSBhbmFseXNpcy1yZXVzZS1sZXZlbD0wIGFuYWx5c2lzLXNhdmUtcmV1c2UtbGV2ZWw9MCBhbmFseXNpcy1sb2FkLXJldXNlLWxldmVsPTAgc2NhbGUtZmFjdG9yPTAgcmVmaW5lLWludHJhPTAgcmVmaW5lLWludGVyPTAgcmVmaW5lLW12PTEgcmVmaW5lLWN0dS1kaXN0b3J0aW9uPTAgbm8tbGltaXQtc2FvIGN0dS1pbmZvPTAgbm8tbG93cGFzcy1kY3QgcmVmaW5lLWFuYWx5c2lzLXR5cGU9MCBjb3B5LXBpYz0xIG1heC1hdXNpemUtZmFjdG9yPTEuMCBuby1zZWktdWR1LXJhdyBuby1keW5hbWljLXJlZmluZSBuby1zaW5nbGUtc2VpIG5vLWhldmMtYXEgbm8tc3Z0IG5vLWZpZWxkIHFwLWFkYXB0YXRpb24tcmFuZ2U9MS4wMCBzY2VuZWN1dC1hd2FyZS1xcD0wY29uZm9ybWFuY2Utd2luZG93LW9mZnNldHMgcmlnaHQ9MCBib3R0b209MCBkZWNvZGVyLW1heC1yYXRlPTAgbm8tdmJ2LWxpdmUtbXVsdGktcGFzcyBuby1tY3N0ZiBuby1zYnJjIG5vLWZyYW1lLXJjgAAANpQoAa8FuBAMf4Gb//zkDnOc52ylKUpTXplqORrUBrqqtkVRoUBPkCvAKsjiIiIwhCEIQl0/WAO8ABwO754l65ssIAFt+ng7UsnDrCBwRAAVsADG2Se51RZWGAASc4+pZBE1sACpAAXyeFqQYqHOsAD8hmyPVUiU1ABKgAMu6XIdsYKXgADR096IaX3dQCpAAa/awRLNNS5wAJ/PgU0aw5Q3yAAAAwBurnll0uF78/Pz9A/Pz8/Pz8/IwACBLJtXPYj4oTLxrOy1BTqgAAAwMSJSw0PW2a2XNa70w+EAAcsQvbgCEhkBzK2VzyDbexQAAAXuS1Ec+qh2K6GehjDtOJQASAobjjEWO+O+32VcoAfY8AAAPxi+F+fnVf/4ZFN7f85T4APZsuhDEKL69XT9CApRoiW8AAADAIOoiqLDpDh86hPcjswxhYAKftMFfP/tzRjwb6ZutTnqAAALVXPIk9xTWnOL+VOJuprYANEptKPokADdoj53gzjOafIAAAYp6cAxjTZyxMzS/WMZYggAgylaxtwFK7dfDQY7LfWRoAAA2B5SqpNCs6s8njAV4BdfABEEJyu9B3Vt2aosr+uJzKIOAAADATYwZ3d3373ve97JAAL5PC1IMVHSBtQALg1iVEPN1AAAOS8iyUTvhsgC+AAinY6SaTeFzAA1+1giWaa3QHwABwidHFcSMNAACSZDAXurceU6AhYAHpMO2Cft8F4ALPwex0q1moBNAATD7ZDFvp9TAAe9Kb4N7/KDIE4ABM2v+mDtNBcAB8vNXHa10YgPwAD6FdIoiaMv8AFvMsVuuJxowgAAAwAx3NbgbHUpubm5ucZGRkZGRkZCgADaqAjX3zmqjeG4Py7y+9aAAAF1tCG7auTiVDv1E4y/3KEAIkoPWbUKyd+PCIeUvopmkIjIaAADBT+c8he7o0mG9Ep+dzPuAFvvYM8gw+HkYdBgYkkSmuAAAPV90hLyecL6DuBQPy8O4IAeQGlecrz/FmSu8gz33zRjQAAB9ujhI7SeO3mHJ8SFlULFADzAbqzZzYyfkOVfhMDkg4AAAJOX0sTp4IZS+Fxd2Upp2gASguFUmlD0ZxDtapXdlsZAEAAABNIYpSlKU9rWta1qBAAUw7XU7rPM0AGCAA8YxaEqDdbkAADFB+Qe7BBdnQRJQAVsSL0rSK9C+ABBVVyDSocIlgMkAEPOf4Kbrt5gIAPxD8bpV32XAGuJYADbSh8Yxnbk7QANtKHxjGduaAC6gBATY3uPgvEN0ADbSh8YxnbmgTpPAAbaUPjGM7cnaABtpQ+MYztzQAXsAICbG9x8F4hugAbaUPjGM7c0AFQAAAiq6kuRH8AAACNttttttigAsQlFO8VOYhtuzmgT8AAAWzr45FPZPUDEJ1W0UAI0Jhk7+KnpelwbXjUUQAAJXp5ntZWegc700XNiAEl6OIudemHEE5rWVyAAAC56aVoIH3P2ccUp7vgBTljRMWqlJaxSVgm54TEAACeTAhsWiMlF9DkxSHgBTljRMWqlJaxSVgm54AAA9RbROoBkq3lo6Pr/oAeotonUAyVby0dH2G89QAAluZi8g4mSaPcqjq7oASjeV5KUTqulFoLD7QAAAwC56aVoIH3P2ccUp7vgBTljRMWqlJaxSVgm54H6AAB+b7CEIQhje973vZiAAp8PF/FZjoBAMyAB5mTizwNFT6AAGMiOs9KUiRkiChgArlwjT9l4hScACDFD7bzT9fkAZcAIgGhNpvjwskQAfiH43SrvsuAOkSwAG2lD4xjO3J2gAbaUPjGM7c0AF7ACAmxvcfBeIboAG2lD4xjO3NAnSeAA20ofGMZ25O0ADbSh8YxnbmgAvYAQE2N7j4LxDdAA20ofGMZ25oALEAABwVIWV8GXVq1atk4cOHDhw28ACRtD4R4pzF5KXtWDk1EAAAMARSKVnWJh5bwqKMfm5fYAHzjourCPTvojjknDHahRAAAHguW0BiiSXXJ1Z9cxpWAD0U698CDCvG0cAEHTTwAAAwAnpbnQny/iQbM+15ItnIAVAC7S54T2pTNYFi9t16ExAAAnxXGYeUjVXRsBcD6ijgAVAC7S54T2pTNYFi9t16AAAPZPK/mpv+DRwymbPCH0AHsnlfzU3/Bo4ZTNnhFsPUAAJems4rHSlsIGmn4jyHOAEqWK/beq65x/5sFiv+9AAAC61pVAuvgNbzZLV+DdiABUALtLnhPalM1gWL23XoIGAACdreIQhCEx73ve90yAAp8PF/FZjoBAMyAB5mTizwNFT6AAGMiOs9KUiRkiChgArlwjT9l4hScACDFD7bzT9fkAZcAIgGhNpvjwskQAfiH43SrvsuAILpUAAB/71znNlRIkSJIlSpUqVKk5gAsZD0lxa9v1zegKUGhkAAAW4Dkuj/GU6Ng1TCsSsAI11nnylA43BEj0gWVoYYAAIiDaJwXMC9JiYuMa5KAEmyiSt0Zv+Op++CiBAAADAAungiXnxtaWc683wYiQAU9ZEav2LgTbmjr6VniAZqEAADmXaEIQhDAxjGMYmcABHzrUxWqyZgYMyAB5vhXE9ms+1AADGgJDWaQBwhKAqwAK6Q/xtKxudzgAQZ392TzJ28QBlwAiC/BkpF8TtIgA/JBrpMNWP2ABNFAAAFvmtrWta3MIQhCDw6ADeBny+2pFBrAbsAH106i0IWbCrYAM0a7gEzi+WkoCTgA1pjT7ra0XR6ABtxkznZ0564AL2AEBhDGE2z7WboAG3GTOdnTnrgAJXiAAAwse85znOpxjGMYuWAAgkEzMVzcwsgG7AB9Tu0yuo0VVsAGZuaXkL3JeEoCTgA1lfZGiQnOD0ADbSh8YxnbmgAvYAQE2N7j4LxDdAA20ofGMZ25oACTcAAAN4IilKUpWO973vd24AJv+2RLxHq6fBIgAWmDbObRU0p9AAiC/BkpF8Tz+NnIACqBt8N34cG6GAEBhDGE2z7XOAXsAIDCGMJtn2s3QANuMmc7OnPXAASKoAABukhta1rXKpSlKUiPABN585qfGbfXwSIAFpFfWcSLg5+gARANCbTfHhf+NnIACp02Mmb1om0MAICbG9x8F4k4BewAgJsb3HwXiG6ABtpQ+MYztzQAEi2AAAa60MzM6wAAAAwG4AEFHVdIWG8EiAAl0fbNBJ3QADj9Qsu54+NnIABHJnihQfIYAGvC91KurgF7AA14XupVz3QAFvfqDEomABIwgAAG6SG1rWtcqlKUpSI8AE3nzmp8Zt9fBIgAWkV9ZxIuDn6ABEA0JtN8eF/42cgAKnTYyZvWibQwAgJsb3HwXiTgF7ACAmxvcfBeIboAG2lD4xjO3NAASMgAABwJENwSSSSSgqqqqqqoCAEdzW1aQ1BVW4cbgAAAQ84f0iYshzB9bsAA9Pk5KMv7tuC88xUAAAH9Y6++e3UOjjudwAkNhwBNIBh48KIgAAAMAtz58iKzmcfA8DCACkxhvHoZV/lB2QiAYEwAAFHExa1rWuxSlKUpFkABT4eL+KzHQCAZkADzMnFngaKn0AAMZEdZ6UpEjJQFWABXLhGn7LxCk4AEGKH23mn6/IAy4ARANCbTfHhZIgA/EPxulXfZcACS1W1jCB/2t7+obqwHVUAEbAAwL+luNf5ZGABCyoK+BsntYJ2ACXk3gyK3XqYAD7Th9b73X96w1QAN6jCSQWoNcAAb1GEkgtQjIDVAA3qMJJBag1wABvUYSSC1CMtxoHFv//E/FEh+BPgDy69IcVS5B6UxABrrahMpyzR0ABDjbL+Jm2HhMQAbuSDSx7K0PAAUbw0c6YdqKwmIAN3JBpY9laHgAKN4aOdMO1R10AErkiCkWR60wADVfMYimvWNEw7uAEPRBMEATk9UoSVHld8JIoAGnS0fe3VaBcrLBTkqf9X4TEAPD1q53QUzJAY/QMasfTjQAe3X09lXj5cF0IwwrGVJDjfYgCLm4hhPZUE1ZqBQciv8u0AEZM9AyGaY8wWEd3N/Y1jJ10AL5Imf+G9BuK/zqnGbvjPwAXyRM/8N6DcV/nVOM3fGewsOMCP/Dom2GnoGnuAkAIyZ8h5mQdZl2FDk6hzXWuACMmegZDNMeYLCO7m/saqxgDAGWZwmhI/Or7zLV65q+Gz7wBlmbsqho2zzY72Ncvm/mBkUDAGWZwmhI/Or7zLV65q+Gz7wBlmbsqho2zzY72Ncvm/mHYnAFYy9a46KxO5dpi3wxcb/8ABWMu+Jeksn4bkiQau9t+Tgo60QAD4QV5bcObbYAE0pEvLoR5HMWAAK8PRk+Ti4lgAQIDx/afeu23LFABS9IGnC/AJkACXk3gyK3VRrDAAF1TEdvtbg9YAL5PC1IMU2iMkDBb//wVfUjTpcYTPUgcdtKhsDoYgAxLbA1WVeoJAAhxtl/EzaaR54AQHJAbhGGGxAAKN4aOdMOoRfLkAGh2zU4vjq14AEBZ6Fc7JGqI5ABods1OL46teABAWehXOyRorzmcgBQwPehLhPXt07/rpuFX7uAB5gN1Zs5sZPyHKvwmByKC9PAEVS8oNHED8XdKeBafCG9+AH45cCjVzqvD8Njn9weclji54AoYHvQlwnr26d/103Cr93ABRf8txCw6DD6WWINv40fV1+gDBT+c8he7o0mG9Ep+dzMGAGCn855C93RpMN6JT87mRKaWLb7/uoYyBWZYCExd2gC3X5J7JiiRBkfGepjPmRRAAwU/nPIXu6NJhvRKfncyMeDgCGrCxyB+etzc4JGCEjN4h4AhqwmB0jnlwJw10wmzqwbMongCi/56mWs65zLGT+zJ/pILwAov+W4hYdBh9LLEG38aPq6/QBgp/g5R8yJfnQ6e5dPl8wYAYKfznkL3dGkw3olPzuZEp6tm4ACPce3YYwaM0wAFDKdz8FwAGOlrQAVR50fdPFuamABIwMWBPf6JMTotQAMFSL5/yVJiwAApOEdJ80Kdh124ACp02Mmb1ok2IAJZz0QEeTL7idP2EH//hv58+tVL9amTd+Fni7tAC3YkJkFwMSlkADkW59rmrOb6f9ADFptQmwFhBEYADc8DZtpzwZAvlyAEQxIg+LMXjI4AFb5Tr1Qo5kwRyAEQxIg+LMXjI4AFb5Tr1Qo5khbvLkAKBFAVnDu+glq58MIKADxJN9frTMlXbN0bMS+ngCJldKvhV8lBlhA2yeQA+oN9x2LIw9+CaT41nFzwBQIoCs4d30EtXPhhBQAob+8C9LuenAPqsFduv0AX+pIGC6kDIGrob5loAL/UkDBdSBkDV0N8vS3BPt9/3UMZArMsAAZ0JwBpSZZPb26H5XfVefshAG43VNFsN5KmHWhBazX9AF/q6EJe65bIDdgPzLQAX+pIGC6kDIGrob5embf0AX+roQl7rlsgN2A/MtABf6kgYLqQMgauhvl7/BwBC0l/+2s4+REt0TNEZAELR8GpZFs91UWYmg7ZL5iQAF9shlBQlmFLwANCSh3ERdOnmkDAA7JoUE/6NvvKACuXCNP2XiAoqJagAYKkXz/kqTFgABScI6T5oU7DrtwAFTpsZM3rRJsQASznogI8mX3Dmo+aX//QJNnjnnOkcolMN4AGfu0ALdiQmQXAxKWQAORbn2uas5vp/0AMWm1CbAWEERgANzwNm2nPBkC+XIARDEiD4sxeMjgAVvlOvVCjmTBHIARDEiD4sxeMjgAVvlOvVCjmSFrGzwAxruAMoRTN7YfRJiMtv4AR12Bqrgi/al114QHHkWYcAObyJywFqh+LgOens3vvAGdUuRSFR/9IB/Vh1PkirwOAIXPUyAZQZudvPQXjVlZAEMnGR/A0rQFrf89H5ZCj+gDAyQq5n6WikqrH+DbJtgBgZIVcz9LRSVVj/Btkam4/Vvv+6hjIFZlgADOhOANOek6RxxkEHMv6Zg2ZfAG7Dy+ujIPm0WZEqQGGmX9AGBktcMccWMqjG/GOcErADAyQq5n6WikqrH+DbI1Tb+gDAyWuGOOLGVRjfjHOCVgBgZIVcz9LRSVVj/BtkcPBwBDJzrXjjid7ZnGTORzf4Ahk4yP4GlaAtb/no/LHzLsKSAAU+Hi/isxzqTAA0JKHcRF06dwhrmQgAxkR1npSkRT6ACuXCNP2XiAxDYwAOA8ZRdoxo8jgAzNzS8he5KGJ94F9X/9h4Pt0d9M4clJW4gEwhUALspHa40xswMAASCJ8wWm0k7AjQARDEiD4sxeMjgAVvlOvVCjmTBomgAiGJEHxZi8ZHAArfKdeqFHMmQKwAqEbVO5/0LH8AA3PA2bac8GSpHLqwAxlcKEwQCTB+2N0WFzoARzluOy19UFLjlriRAbAOALp4Il58bWlnOvN8GFEAFnFuEVBVfKTJDCjTBnQ8HAG1PQEkLJae4Gbre0HYgDdF5uCXTT+q/fOh5d1NpADAZ5Y4wDfaw3iVYM8IgBgM8scYBvtYbxKsGdp0S6KwBRHgRRa1CXI3TRurl3wAojuz+JJIGoPp88DYgzgcAbowHchSXMd/uB/dx1kAQwUm1egjQAbimWE6OVg5oAQwVJz8IIDHu71d4tiGAIYKTavQRoANxTLCdHLPSAGAz/VDzkL+8AGYAkphADAZ5Y4wDfaw3iVYM7TjnYboAC/EugGRSOK0QBHISHz2zt6W6NkABY7xbYWAZQZYAgT/7PcG4WWEns4ABppdKsqLdQhQAl+ke+nROsj/afABAld9KjSQQ1gAWqSO8spZY0B1iNqD/4ZvVvqR4gADJPagAXkyCixyXn50AAeOrKH50ZzpulFABNLCDkHz3oDCACRraeAFKTFX2qh4AJ+1rXsDDR8AgARBfgyUi+Jpap/wAkNpb2rtTV7BgBAYQxhNs+0xoJrnyACWoW1gLI1eLGAEBhDGE2z7THO6IALChPDiqEnsMQAS1C2sBZGro+Dz5ABLULawFkavFjACAwhjCbZ9pjndEAFhQnhxVCT2GIAJahbWAsjV0ephEs4/7g/DeQAyAC7N5WACb/tkS8R6tXqAD66dRaELNeHGhAAKUTGS3Hnm4pgAPyQa6TDVjtb3AJgBAYQxhNs+1QIABtxkznZ055KiAmAEBhDGE2z7VAgAG3GTOdnTnkqB0gCYAQE2N7j4Lw4EAA20ofGMZ236iAmAEBNje4+C8OBAANtKHxjGdt+n96QABtpQ+MYztxMkAFg14Dz5N4RTKkAAbaUPjGM7cTJABYNeA8+TeEUmf3LOP/ek8I1QAyADA9E0AC3baOirbU/mwALSK+s4kXBhmASABEA0JtN8eEzAADWV9kaJCczKA0+QASznogI8mYIxgBATY3uPgvCjndEAFg14Dz5N4WMQASznogI8mX4C99XRABYUJ4cVQk9hiACWoW1gLI1dIIdEAFhQnhxVCT2GIAJahbWAsjV0gxJ8gAlqFtYCyNXixgBAYQxhNs+0xzuiACwoTw4qhJ7DEAEtQtrAWRq6P66eWcf9wfhvIAZABgeiaABb0p+bEKNTtsAC0wbZzaKmi7euOts55EAHV5/l+O5EKjAAVOmxkzetEVP6hABYNeA8+TeFjEAEs56ICPJl+AQ58gAlnPRAR5MwRjACAmxvcfBeFHO6IALBrwHnybwsYgAlnPRAR5Mvv+wE9nH+v9SRfJIAw/BNAAt22joq21P5sAC0ivrOJFwYZgEgARANCbTfHhMwAA1lfZGiQnMygNPkAEs56ICPJmCMYAQE2N7j4Lwo53RABYNeA8+TeFjEAEs56ICPJl+AsSwEwANeF7qVcQQABb36gxJ70QEwANeF7qVcQQABb36gxJ70zzogASenUTgsbEAB+ETarY8RDogASenUTgsbEAB+ETarY8PsSIATPZOQAJPTqJwWNiAA/CJtVseLNuQAJPTqJwWNiAA/CJtVseJPRSwANeF7qVcQQABb36gxJ72P+AALe/UGJQKSABJ6dROCszWZQEwAgJsb3HwXhrQAOX20vYwxlX34iAAgkEzMVzcwKHABtO4m3KwohdE894AMzc0vIXuStiAAqdNjJm9aIqU0gADbSh8YxnbiZIALBrwHnybwim90z5ABLOeiAjyZgjGAEBNje4+C8KOd0QAWDXgPPk3hYxABLOeiAjyZfgEOfIAJZz0QEeTMEYwAgJsb3HwXhRzuiACwa8B58m8LGIAJZz0QEeTL8BJBYOAF5LnRzo7hit3w2AAN6sx3aSxbh26LeZqwA5uC5bQ1z1X99L4ADds9mYteeDHhNMiYzQAegAuPnnnhDgMzBgCCTIIhnE/sf7YCVOkAL0TqI+98oiUD8AQAvSC5EE7Th/4ly+wwia5/62rnP/N0ACxIFQBZrYTsphncFtduUAF6J1Efe+URKB9y9jQAg7jM9OumVJ5tsBgCDuMz066ZUnm2rVkBoAQdxmenXTKk822AwBB3GZ6ddMqTzbVrPSAF6J1Efe+URKB+AIAXonUR975REoH3LvlsboAC+2QygoSzCl4AGhJQ7iIunT3YrgAdk0KCf9G33lABXLhGn7LxAYcrAQAMFSL5/yVJiwAApOEdJ80KdiOvIACp02Mmb1ok2IAJZz0QEeTL8BGH6QABtpQ+MYztxMkAFg14Dz5N4RTKkAAbaUPjGM7cTJABYNeA8+TeEUtq6IALBrwHnybwsYgAlnPRAR5MvwEOiACwa8B58m8LGIAJZz0QEeTL8BFIZklnH/biFlPkkAXL8MUUADAv6W41/kccAFDR+o0Zv1P4EgAMlJwiCguyQAAT0uaDNp4GEMXRABBRCI9x4KCiABvUYSSC0/7odEAEFEIj3HgoKIAG9RhJILT/suJlmC//36jKIXMufpofH5gEAIDnxJAAxLbA1WVeoJAAhxtl/EzaaXaQAS7I+6LQvEvgAKN4aOdMOokQ5oAGh2zU4vjq14AEBZ6Fc7JGrArACA5IDcIww2IABRvDRzph1En31pAB1AIbLktA/uWTKKewQRQHgCjdIGcq2dp36vJcXZbNlvEHAF2mvWwMnOd03ojQkgM9OMALRY3NFuhxwcIrHokV8xFSag4A25ihreicDRIJzgxfM7uxQBvCkh8t1umduB4HgClc+hbSAGCh3JN6VzQWILHWh7ilr4AMFDuSb0rmgsQWOtD3FLKeYgzXP/WKFiK5oAZ352AH2yVUlPqFBntoej8PSyDYgCGo6nKMV6FHiw84oSBmbZPSAGCh43aWyb5RwXJlPkzPtfABgodyTelc0FiCx1oe4pZT88HAG8KUGa1KvMLrugkDQSvgQACGo6nKMV6FHiw84oSBmbZPSAGCh43aWyb5RwXJlPkzPtfABgodyTelc0FiCx1oe4pZUPpHBgAGoiPHeakURgAHeNjaz6nXACRQAPvqRfWiXpvAAa6ic99nYOVqoeAB2By0su1Z0oADJScIgoLq0qf8AGsMdl4m7yqYAL5PC1IMU25UQZZx//rUU2iWrzE4D8Oer0iwLT87ABiW2Bqsq9QSABDjbL+Jm00u0gAl2R90WheJfAAUbw0c6YdRIhzQANDtmpxfHVrwAICz0K52SNWBWAEByQG4RhhsQACjeGjnTDqJQnDSADqD8z1C3YqWjSIIw2aNc9AFG/Z2D/YhGCbR2cRsn4ECIOALtZSL2eGY4PrQmAnAI6TgAWjIdP3J6/MDtHAB2kQeVU1BwBt0zxL2EPyLH/rFm0byecgDeIo/3O8t01Msg/wZjEJA2kAMFP5zyF7ujSYb0Sn53MwYAYKfznkL3dGkw3olPzuZGMxBmuf+tq5z/zdAAzvzsAPt0fI0e0aTfrgtQAWpgIrAENWEwOkc8uBOGumE2dWDoglS3/BuAAU+Hi/isxzqTAA0JKHcRF06fKESADGRHWelKRFPoAK5cI0/ZeICit4CABgqRfP+SpMWAAFJwjpPmhTsR15AAVOmxkzetEmxABLOeiAjyZfcNIpZgv/7dwt3bfb935oE/EAW9JABANI/r+f9RfyABbTUv8HqlQI9pABi02oTYCwgiMABueBs2054MlSarACoRtU7n/QsfwADc8DZtpzwZKnSADFptQmwFhBEYADc8DZtpzwZKhOGkAHQiP5mpAdvPrZcWk7gCiPfpHLVSrM4ZZUyBxBwBc9NK0ED7n7OOKU9bwAswI+KS7nJSlJiK7483g4A2fdyehRwMXrpZ6obUAbjdU0Ww3kqYdaEFrVtIAX+pIGC6kDIGrob5loAL/UkDBdSBkDV0N8vSzMZsZ/4fsIbHNEAAkWdgB8xFD+zmPOAO8g8axSAIWj4NSyLZ7qosxNCBPSAF/q6EJe65bIDdgPzLQAX+pIGC6kDIGrob5e/9QcAbjgM3QxVIb8N7xAuaACFo+DUsi2e6qLMTQgT0gBf6uhCXuuWyA3YD8y0AF/qSBgupAyBq6G+Xv8qDBgAI9x7dhjBozTAAUMp3PwXAAZAJFABVHnR908W5qYAEjAxYE9/okxQ8BAAwVIvn/JUmLAACk4R0nzQp2I68gAKnTYyZvWiTYgAlnPRAR5MvuGkUswX/+tEPORKWEzxSY6XYALekgAgGkf1/P+ov5AAtpqX+D1SoEe0gAxabUJsBYQRGAA3PA2bac8GSpNVgBUI2qdz/oWP4ABueBs2054MlTpABi02oTYCwgiMABueBs2054MlQnDSADpbILJD50dr5wblSyezQBRhl+ulCDccLIsa0STeIg4AutaVQLr4DW82S1fg3KgAWfMwxILBb7hB3PkTo3abwcAbYaeHR4neqJL9zOD0MyAN2Hl9dGQfNosyJUgMNQ2kAMDJCrmfpaKSqsf4Nsm2AGBkhVzP0tFJVWP8G2RqZmM2M/8P2ENjmiAASLOwA+sWB/jjiijYYdQw/YfYAhk4yP4GlaAtb/no/LIc9IAYGS1wxxxYyqMb8Y5wSsAMDJCrmfpaKSqsf4Nsjh+oOAN2IBxKqqcT5JcuS6hQuAIZOMj+BpWgLW/56PyyHPSAGBktcMccWMqjG/GOcErADAyQq5n6WikqrH+DbI4eVBgwAEe49uwxg0ZpgAKGU7n4LgAMgEigAqjzo+6eLc1MACRgYsCe/0SYoeAgAYKkXz/kqTFgABScI6T5oU7EdeQAFTpsZM3rRJsQASznogI8mX3DSKWYL//G/J/TRE2NqPER8QBb0kAEA0j+v5/1F/IAFtNS/weqVAj2kAGLTahNgLCCIwAG54GzbTngyVJqsAKhG1Tuf9Cx/AANzwNm2nPBkqdIAMWm1CbAWEERgANzwNm2nPBkqE4aQAdHtBm3Jk8LI5iSiCniAKK6UvVtQ6P2RGvpPRNEHAF08ES8+NrSznXm+DCiACzi3CKgqvlJkhhRpgwTeDgDanoCSFktPcDN1vaDsQBui83BLpp/VfvnQ8u6m0gBgM8scYBvtYbxKsGeEQAwGeWOMA32sN4lWDO0DMxmxn/yBFkWRzRAAJFnYAfSNhMq1bi4AQUAikYcAQwUm1egjQAbimWE6OWekAMBn+qHnIX94AMwBJTCAGAzyxxgG+1hvEqwZ2m/UHAG6MB3IUlzHf7gf3cdZAEMFJtXoI0AG4plhOjlnpADAZ/qh5yF/eADMASUwgBgM8scYBvtYbxKsGdpvKgwYACPnWpitVkx6YAChxeqYYliykAkUAFU4QnBGF96kwAJGtp4AUpMVRQ8BAAwYzK9lEX1vgABSiYyW4882iOvIACqBt8N34cF7EAEtQtrAWRq6IaRSzBf/N0+/eKGsAAW9JABANI/r+f9RfyABbaPnIY/qbwe0gAxabUJsBYQRGAA3TMxGYE/z5UmqwAqEbVO5/0LH8AA3TMxGYE/z5U6QAYtNqE2AsIIjAAbpmYjMCf58qE4iaAB9C0RaW7D4qYADPKysektd29oDwAIM7+7J5k7ZyIAOs7NxRvqCgh/lUAA1pjT7ra0W9pABYUJ4cVQk86ZUgADbjJnOzpzzskAFhQnhxVCTzgejJWcf9wfhvIAZAAJJnYAQDSP6/n/UX8gAW2j5yGP6m8HtIAMWm1CbAWEERgAN0zMRmBP8+VJqsAKhG1Tuf9Cx/AAN0zMRmBP8+VOkAGLTahNgLCCIwAG6ZmIzAn+fKhOImgAfOVnXYJbxZMABndjgOGFfYNoDwAIMUPtvNP11kQAdXn+X47kQOH+VQADWV9kaJCc1tIALBrwHnybwimVIAA20ofGMZ24mSACwa8B58m8IgejJWcf+9J4RqgBkAAkmdgBANI/r+f9RfyABbTUv8HqlQI9pABi02oTYCwgiMABueBs2054MlSarACoRtU7n/QsfwADc8DZtpzwZKnSADFptQmwFhBEYADc8DZtpzwZKhg2NgAWY2PlFsDY4HAAka2ngBSkxWDYCABgxmV7KIvrfAAClExktx55tDqi8gAKoG3w3fhwXsQAS1C2sBZGrpBDogAsKE8OKoSewxABLULawFkauj1psDlBwAotJDJea9A/8ABBNFgGkCEjZ7GgAeASN3eq9eIJgAm/7ZEvEerDCkg4Abl2yyyzlutAgAnTvKivcY0iI1YAVCNqnc/6Fj+AAbpmYjMCf58qBE42ABZcnG8octwgQAx1SK8lvLrnyjYABnDLI44CaLAgBCuSIdYyx3T3dXkADkW59rmrOfLwALLk43lDlt7olyAAzuxwHDCvs2UADBUi+f8lSWBBkXWwf6iyj5R4gDdSFQAw42vqD4H9nHAA0JKHcRF06e60gAzuJBhpdTIvrABFP9Ps4FtvDl3pABncSDDS6mRfWACKf6fZwLbeHUDgB0qSBGs9aauGACKf6fZwLbeHZEhTAAHumRnQ0FCAA89haUGto2AgAKH83nGeUAABFE/PfqmPRJ/wAPJ2rHoHqGABrwvdSrac7ogASenUTgsbEAB+ETarY8Okiz/H/6Yvk//JQAD7RJAAZfQvqdz5AATID6QAeW9pAAnO3Q5NPGAAXJB/HFoVPurABCzZezez4AAuSD+OLQqnSABOduhyaeMAAuSD+OLQq1S4mgAfOVnXYJbxZMABndjgOGFfYNoDwAIMUPtvNP11kQAdXn+X47kQPh8A4AD8Q/G6Vd9hVAANtKHxjGdt+ogJgBATY3uPgvDgQADbSh8YxnbfpZkXWcf/noBB+UmauywINlIVAC3YkJkFwMSlkADkW59rmrOb8jSADFptQmwFhBEYADc8DZtpzwZKfdWAFQjap3P+hY/gAG54GzbTngyPkVy18gByd4AKro08TxtORAE/05jY0Wwuwdoa5AwAUHFUjCBxYujILpABKXfFaGVogqMudN7ekALsh7zgNmSuyySvQAvROoj73yiJQPuXsaAEHcZnp10ypPNtgMAQdxmenXTKk821aoZF2uf+tq5z/zdAA9EhUAWbO3MtcSuULn0pABeidRH3vlESgfcvY0AIPB5u5nnTyE9ieYAg7jM9OumVJ5tq1jurAE+8MRC/LRZ0XEj4AT7avCz5P4BRNtDOBwBsqdWZKf/Jhyl5iAIO4zPTrplSebatbqXN0ABfbIZQUJZhS8ADQkodxEXTp7sVwAOyaFBP+jb7ygArlwjT9l4gMIpQ8AE/CqKn5RL6ggARANCbTfHg+1T/gBIVz+sBc070GAEBNje4+C8KN2AQcAKLSQyXmvQP/AAQSCZmK5uX09jQAPAJG7vVevEEwATefOanxm3PCkg4Abl2yyyzlutAgAnQwuVKFhpQRqwAqEbVO5/0LH8AA3PA2bac8GSlJcWQX+/8s+AFYXgCtkHl9AAgLPQrnZJJdAA5CBki2DTmoXIACZGdiyarztoAEeEreUxWZn0h7wAS8m8GRW61uAAfacPrfe6XqaQABRIA3Z8zQlSACCiER7jwSyPZrrOP/9TpY+0lcom9GTmPwUWAJrCoARjtkOBwI5QQAKj1xE6Wbi1GkAEuyPui0LxL4ACjeGjnTDqJSarACA5IDcIww2IABRvDRzph1Ep0gAl2R90WheJfAAUbw0c6YdRKN16QAdQCGy5LQP7lkyinsEEUB4Ao3SBnKtnad+ryXF2WzZbxBwBdpr1sDJzndN6I0JIDPTjAC0WNzRboccHCKx6JFfMRHN4OANuYoa3onA0SCc4MXzO7sUAbwpIfLdbpnbgeB4ApXPoW0gBgodyTelc0FiCx1oe4pa+ADBQ7km9K5oLEFjrQ9xSyazk6E//5jMvgy4AAkOdgB9slVJT6hQZ7aHo/D0sg2IAhqOpyjFehR4sPOKEgZm2T0gBgoeN2lsm+UcFyZT5Mz7XwAYKHck3pXNBYgsdaHuKWU/1BwBvClBmtSrzC67oJA0Er4EAAhqOpyjFehR4sPOKEgZm2T0gBgoeN2lsm+UcFyZT5Mz7XwAYKHck3pXNBYgsdaHuKWU/ltwYABqIjx3mpFEYAB3jY2s+p1wAkUAD76kX1ol6bwAGuonPfZ2DXQ8BAAjwlbymKzjYAA8/xQJ4yFOOvIAB9pw+t97qlEADeowkkFp/vafSzBf/8Hn51ZOiAFJl5SKngEANeuwAYltgarKvUEgAQ42y/iZtNLtIAJdkfdFoXiXwAFG8NHOmHUSk1WAEByQG4RhhsQACjeGjnTDqJTpABLsj7otC8S+AAo3ho50w6iUdwmgAoYHvQlwnr26d/103Cr93AA8wG6s2c2Mn5DlX4TA5FB3pACkfT6B0BJcz/hZJjjYiLgAEwIZNIL4EUyf/GFrf+Lrq7CsAUMD3oS4T17dO/66bhV+7gAov+W4hYdBh9LLEG38aPrOBwBvEUf7neW6amWQf4MxiGfAENWEwOkc8uBOGumE2dWDt5Nu1z/1tXOf+boAHW8KgC3X5J7JiiRBkfGepjPmRRAAwU/nPIXu6NJhvRKfncyM2NACGrCxyB+etzc4JGCEjN4h4AhqwmB0jnlwJw10wmzqwdsHNACGrCxyB+etzc4JGCEjN4h4AhqwmB0jnlwJw10wmzqwdz0gBgp/g5R8yJfnQ6e5dPl8wYAYKfznkL3dGkw3olPzuZGUVxwYACPce3YYwaM0wAFDKdz8FwAGQCRQAVR50fdPFuamABIwMWBPf6JP2qh4AJ+FUVPyiX1BAAiAaE2m+PB9qn/ACQrn9YC5p3oMAICbG9x8F4UZVpz/H//hv58+tVL9amTd+AeGJIAIBpH9fz/qL+QALaal/g9UqBHtIAMWm1CbAWEERgANzwNm2nPBkohzQARDEiD4sxeMjgAVvlOvVCjmTIFYAVCNqnc/6Fj+AAbngbNtOeDJUV60gA6ER/M1IDt59bLi0ncAUR79I5aqVZnDLKmQHL5D8gCjOna94iEMunO2drEgBLczF5BxMk0e5VHVIehgAvduXQvOvVfV8iTXAQAX+pIGC6kDIGrob5e/Np0J//zTxIhXHAALoK7AD5iKH9nMecAd5B41ikAQtHwalkWz3VRZiaECekAL/V0IS91y2QG7AfmWgAv9SQMF1IGQNXQ3y9/ng4A3HAZuhiqQ34b3iBc0AELR8GpZFs91UWYmhAnpAC/1dCEvdctkBuwH5loAL/UkDBdSBkDV0N8vgiuODAAR7j27DGDRmmAAoZTufguAAyASKACqPOj7p4tzUwAJGBiwJ7/RJ+1UPABPwqip+US+oIAEQDQm03x4PtU/4ASFc/rAXNO9BgBATY3uPgvCjKtOf4//91sYnQ01DkpNEnVADwxJABANI/r+f9RfyABbTUv8HqlQI9pABi02oTYCwgiMABueBs2054MlEOaACIYkQfFmLxkcACt8p16oUcyZArACoRtU7n/QsfwADc8DZtpzwZKivWkAHS2QWSHzo7Xzg3Klk9mgCjDL9dKEG44WRY1okm8RBwBda0qgXXwGt5slq/BuVAAs+ZhiQWC33CDufInRvqag4A2w08OjxO9USX7mcHoZkAbsPL66Mg+bRZkSpAYahtIAYGSFXM/S0UlVY/wbZNsAMDJCrmfpaKSqsf4Nsjhm06E//5p4kQrjgAF0FdgB9YsD/HHFFGww6hh+w+wBDJxkfwNK0Ba3/PR+WQ56QAwMlrhjjixlUY34xzglYAYGSFXM/S0UlVY/wbZHDzwcAbsQDiVVU4nyS5cl1ChcAQycZH8DStAWt/z0flkOekAMDJa4Y44sZVGN+Mc4JWAGBkhVzP0tFJVWP8G2RxRXHBgAI9x7dhjBozTAAUMp3PwXAAZAJFABVHnR908W5qYAEjAxYE9/ok/aqHgAn4VRU/KJfUEACIBoTab48H2qf8AJCuf1gLmnegwAgJsb3HwXhRlWnP8f/+g66z0C9D+zfHt+AeGJIAIBpH9fz/qL+QALaal/g9UqBHtIAMWm1CbAWEERgANzwNm2nPBkohzQARDEiD4sxeMjgAVvlOvVCjmTIFYAVCNqnc/6Fj+AAbngbNtOeDJUV60gA6PaDNuTJ4WRzElEFPEAUV0perah0fsiNfSeiaIOALp4Il58bWlnOvN8GFEAFnFuEVBVfKTJDCjTBnTUHAG1PQEkLJae4Gbre0HYgDdF5uCXTT+q/fOh5d1NpADAZ5Y4wDfaw3iVYM8IgBgM8scYBvtYbxKsGdps2nQn//oWprQVxwAC6CuwA+kbCZVq3FwAgoBFIw4AhgpNq9BGgA3FMsJ0cs9IAYDP9UPOQv7wAZgCSmEAMBnljjAN9rDeJVgztN54OAN0YDuQpLmO/3A/u46yAIYKTavQRoANxTLCdHLPSAGAz/VDzkL+8AGYAkphADAZ5Y4wDfaw3iVYM7TorjgwAEfOtTFarJj0wAFDi9UwxLFlIBIoAKpwhOCML71JgASNbTwApSYq+1UPABP2ta9gYaPgEACIL8GSkXxNLVP+AEhtLe1dqavYMAIDCGMJtn2mMq05/j/+sVEsv+SgAHhiSACAaR/X8/6i/kAC20fOQx/U3g9pABi02oTYCwgiMABumZiMwJ/nyqKE0VFABNLCDkHz3oDCACRraeAFKTFYNgIAGDGZXsoi+t8AAKUTGS3Hnm0BM5/wAkNpb2rtTV7BgBAYQxhNs+0xzuiACwoTw4qhJ7DEAEtQtrAWRq6IajXTBf+UScFChrAAGvXYAQDSP6/n/UX8gAW2j5yGP6m8HtIAMWm1CbAWEERgAN0zMRmBP8+VJqsAKhG1Tuf9Cx/AAN0zMRmBP8+VOkAGLTahNgLCCIwAG6ZmIzAn+fKivYmgAfOVnXYJbxZMABndjgOGFfYNoDwAIMUPtvNP11kQAdXn+X47kQOH+VQADWV9kaJCc1tIALBrwHnybwimVIAA20ofGMZ24mSACwa8B58m8IgezXWcf+9J4RqgBkAAmsKgBbsSEyC4GJSyAByLc+1zVnN+RpABi02oTYCwgiMABueBs2054MlFv8diaAB9C0RaW7D4qYADPKysektd29oDwAIM7+7J5k7ZyIAOs7NxRvqCgiDAOAA/JBrpMNWPSoABtxkznZ055KiAmAEBhDGE2z7VAgAG3GTOdnTnkgj1qWcf9wfhvIAZAAKlnYAQDSP6/n/UX8gAW2j5yGP6m8HtIAMWm1CbAWEERgAN0zMRmBP8+BzisAKhG1Tuf9Cx/AAN0zMRmBP8+VOkAGLTahNgLCCIwAG6ZmIzAn+fA1KKigAmimFgBgIgrCACRgYsCe/0SgbAQAMFSL5/yVJiwAApOEdJ80KdgKZP+AEhXP6wFzTvQYAQE2N7j4Lwo53RABYNeA8+TeFjEAEs56ICPJl9w8NlmC/4fYexj7AAbVJABANI/r+f9RfyABbTUv8HqlQI9pABi02oTYCwgiMABueBs2054Mgc4rACoRtU7n/QsfwADc8DZtpzwZKnSADFptQmwFhBEYADc8DZtpzwZA1KKigAQJZ+5uNyEAB57C0oNbRsBAAUP5vOM8oAACKJ+e/VMCmT/gAeTtWPQPUMADXhe6lW053RAAk9OonBY2IAD8Im1Wx3jw2WYL/yiTgoUNYAA2qSAAy+hfU7nyAAmQH0gA8t7SABOduhyaeMAAuSD+OLQg5xWACFmy9m9nwABckH8cWhVOkACc7dDk08YABckH8cWhBqUVFABNFMLADARBWEAEjAxYE9/olA2AgAYKkXz/kqTFgABScI6T5oU7AUyf8AJCuf1gLmnegwAgJsb3HwXhRzuiACwa8B58m8LGIAJZz0QEeTL7h4bLMF/+20gs0bmR2bRgDapIAIBpH9fz/qL+QALaal/g9UqBHtIAMWm1CbAWEERgANzwNm2nPBkDnFYAVCNqnc/6Fj+AAbngbNtOeDJU6QAYtNqE2AsIIjAAbngbNtOeDIGpRBwBBni9Pf8f+sw4FhADD4bFCpytNqIa/Y2aelADigNhnwKrEhJ5jOAMqvufWQZBK8/cWVNABBni9Pf8f+sw4FhAEHcZnp10ypPNtWCwBdrn/rauc/83QABeoVAFmztzLXErlC59KQAXonUR975REoH3L2NACDwebuZ508hPYnmAIO4zPTrplSebasHwKwBPvDEQvy0WdFxI+AE+2rws+T+AUTbQzgcAbKnVmSn/yYcpeYgCDuMz066ZUnm2rBy0XtAAa/74N4J2N9DABFP9Ps4FtvCra9DzAA7JoUE/6NvvKACuXCNP2XiAx5aQAMFSL5/yVJiwAApOEdJ80KdgAsXpABImSHmA0B75HABpHE9i+R0RuDpABXftg1BuD0BWAB+i36yYyD9InnSADAMkIRByEYnkADkW59rmrOb8jSADFptQmwFhBEYADc8DZtpzwZAELAAAAAJQIB0Al+EMYLcEuR8csEkWgAAAMAAAMAwgB4Jy7tb8DSAAuICDg=";
// Where Linux Play starts a Dolby Vision title (LINUX-PLAYER-PLAN.md §4.1). Saved in
// this browser only; the handoff itself lives with play() in preplay-selection.
function openInCard(){
  const linux=linuxPlayerClient(), current=openInPreference();
  const options=[["browser","This browser"],["player","plurx Player (Linux)"]];
  return setCard(`${cardHead("Dolby Vision playback on Linux","Use the native player for Dolby Vision on Linux. Saved in this browser.")}
    <div class="setfields"><div><label for="open-in">Open Dolby Vision titles in</label>
      <select id="open-in" ${linux?"":"disabled"} onchange="saveOpenIn(this)">${options.map(([value,label])=>`<option value="${value}" ${current===value?"selected":""}>${label}</option>`).join("")}</select></div></div>
    <p class="hint">${linux?"With plurx Player selected, only Dolby Vision titles open in plurx Player (mpv) on this Linux computer. Other titles play in this browser.":"Available only in a Linux browser. All titles play in this browser on this computer."} plurx Player preserves Dolby Vision that a browser cannot show. Browsing stays here; eligible Play actions use a one-time code. Signing out of the web app also stops plurx Player playback, because its access is revoked with this sign-in.</p>
    <div class="err" id="open-in-error" role="status"></div>`,{local:true});
}
function saveOpenIn(control){
  const err=document.getElementById("open-in-error");
  if(err)err.textContent="";
  if(!linuxPlayerClient()){control.value="browser";return;}
  const value=String(control.value);
  if(!["browser","player"].includes(value))return;
  try{
    if(value==="browser")localStorage.removeItem(OPEN_IN_KEY);
    else localStorage.setItem(OPEN_IN_KEY,"player");
    toast(value==="player"?"Dolby Vision titles now open in plurx Player on Linux":"Dolby Vision titles now play in this browser");
  }catch(e){
    control.value=openInPreference();
    if(err)err.textContent="This browser could not save where titles open.";
  }
}
function hdrDisplayPeakCard(){
  const peak=hdrDisplayPeakCaps().max_nits||"auto";
  const options=[["auto","Auto (unknown)"],...[400,500,600,800,1000,1400,1600,2000,2500,3000,4000,5000].map(n=>[n,`${n} nits`])];
  return setCard(`${cardHead("HDR display peak","Saved in this browser; reported to the server for new playback. Current playback and its prepared successors keep their target.")}
    <div class="setfields"><div><label for="hdr-display-peak">HDR display peak</label>
      <select id="hdr-display-peak" onchange="saveHdrDisplayPeak(this)">${options.map(([value,label])=>`<option value="${value}" ${String(peak)===String(value)?"selected":""}>${label}</option>`).join("")}</select></div></div>
    <p class="hint">Auto sends no peak: browsers cannot report nits. For Pro Display XDR or Studio Display XDR, start with <b>1000 nits</b> (sustained full-field), rather than the 1600-nit highlight peak. If your exact peak is not listed, choose the next lower value. Choosing too high can bring clipping back.</p>
    <details><summary>PQ highlight comparison</summary>
      <p class="hint">Play this synthetic BT.2020 PQ video on your HDR display. Each column has a 90% left half and 100% right half. Pick the highest labeled step whose two halves you can still tell apart. The labels run left to right.</p>
      <video controls muted playsinline loop preload="none" aria-label="PQ highlight pairs from 100 to 4000 nits" style="width:100%;max-width:1024px" src="${HDR_PEAK_PATTERN_URI}"></video>
      <table style="width:100%;max-width:1024px;table-layout:fixed"><tr>${[100,200,400,600,1000,1600,2000,2500,3000,4000].map(n=>`<th scope="col">${n}</th>`).join("")}</tr></table>
      <p class="hint">Values are nits in the encoded signal. Requires HEVC Main10 playback and actual HDR output. This app cannot verify HDR presentation; browsers may reject this clip or tone-map it to SDR. If that happens or HDR output is uncertain, keep Auto or use a known sustained display specification. This visual comparison is not an optical calibration.</p>
    </details><div class="err" id="hdr-peak-error" role="status"></div>`,{local:true});
}
function saveHdrDisplayPeak(control){
  const err=document.getElementById("hdr-peak-error");
  if(err)err.textContent="";
  const value=String(control.value);
  if(!["auto","400","500","600","800","1000","1400","1600","2000","2500","3000","4000","5000"].includes(value))return;
  try{
    if(value==="auto")localStorage.removeItem("plurx.hdrDisplayPeak");
    else localStorage.setItem("plurx.hdrDisplayPeak",value);
    toast("HDR display peak saved for the next playback");
  }catch(e){
    control.value=String(hdrDisplayPeakCaps().max_nits||"auto");
    if(err)err.textContent="This browser could not save the HDR display peak.";
  }
}
// Graduated from Developer on 2026-11-18 (Paul): Dolby Vision and HDR
// processing, server delivery choices and Jellyfin compatibility.
function dolbyVisionHdrProcessingCard(settings,readiness){
  return setCard(`${cardHead("Dolby Vision processing","Use supported Dolby Vision picture information when delivering HDR or display-targeted SDR.","")}
    ${togRow("dv-hdr-processing","Process Dolby Vision for HDR and targeted SDR","Default off. Applies to new playback when processing is available.",!!settings.dolby_vision_hdr_processing)}
    <details class="setdetails"><summary>Details</summary><div class="setdetails-body">
    <p class="hint">New playback attempts supported Dolby Vision processing when the worker has the required tools and resources. Unsupported sources or processing failures use compatible playback. Native Dolby Vision and required color conversion are preserved. Readiness never prevents saving. A running movie is unchanged.</p>
    ${devReq(readiness,"dolby_vision_hdr_processing","dv_hdr_backend_reference","Qualified backend and reference","Validate HDR output against an independent reference.")}
    ${devReq(readiness,"dolby_vision_hdr_processing","dv_hdr_encoder_matrix","Production encoder matrix","Test processing with the encoders used by playback workers.")}
    ${devReq(readiness,"dolby_vision_hdr_processing","dv_hdr_bitrate_quality","Quality at delivery bitrates","Compare picture quality at delivery bitrates.")}
    ${devReq(readiness,"dolby_vision_hdr_processing","dv_hdr_physical_playback","Physical playback validation","Test HDR display output, startup, seeking, fallback and sustained playback on supported devices.")}
    </div></details>
    <div class="err" id="dv-hdr-processing-error" role="alert"></div>${setCardFoot("saveDolbyVisionHdrProcessing")}`,{id:"dv-hdr-processing-card"});
}
async function saveDolbyVisionHdrProcessing(btn){
  const card=document.getElementById("dv-hdr-processing-card");
  const revision=Number(card&&card.dataset?card.dataset.revision||0:0);
  const err=document.getElementById("dv-hdr-processing-error");if(err)err.textContent="";if(btn)btn.disabled=true;
  try{
    const saved=cacheSettings(await api("/settings",{method:"PUT",body:{dolby_vision_hdr_processing:(/** @type {HTMLInputElement} */ (document.getElementById("dv-hdr-processing"))).checked}}));
    if(!card||document.getElementById("dv-hdr-processing-card")!==card)return;
    if(Number(card.dataset&&card.dataset.revision||0)!==revision){toast("Earlier preference saved; newer edit remains unsaved");return;}
    card.outerHTML=dolbyVisionHdrProcessingCard(saved,DEVELOPER_READINESS);
    toast("Dolby Vision HDR preference saved; applies to new playback decisions");
  }catch(error){if(err)err.textContent=error.message||String(error);}finally{if(btn)btn.disabled=false;}
}
function dolbyVisionFelReencodeCard(settings,readiness){
  return setCard(`${cardHead("FEL preservation for Profile 8.1","Use the enhancement layer when making a new Profile 8.1 picture.","")}
    ${togRow("dv-fel-reencode","Preserve FEL when converting to Profile 8.1","Default off. Dolby Vision conversion must also be allowed.",!!settings.dolby_vision_fel_reencode)}
    <details class="setdetails"><summary>Details</summary><div class="setdetails-body">
    <p class="hint">This preference never enables conversion by itself. New playback attempts FEL reconstruction for supported Profile 7 sources when the worker has the required tools and resources. Unsupported sources or processing failures keep the existing permitted conversion fallback. Native Dolby Vision is preserved. Readiness never prevents saving. A running movie is unchanged.</p>
    ${devReq(readiness,"dolby_vision_fel_reencode","dv_fel_backend_reference","Qualified backend and reference","The processing helper on this node, the conversion permission the reconstructed 8.1 replaces, and the composition proof against the helper's FEL master render.")}
    ${devReq(readiness,"dolby_vision_fel_reencode","dv_fel_worker_budget","Worker CPU budget for one live reconstruction","Where this node's renderer decodes, and whether one FEL compose + encode graph fits its software budget.")}
    ${devReq(readiness,"dolby_vision_fel_reencode","dv_fel_live_slot","Live reconstruction slot","One live FEL reconstruction per worker; a play beyond it gets the plain conversion with the reason.")}
    ${devReq(readiness,"dolby_vision_fel_reencode","dv_fel_encoder_matrix","Production encoder matrix","Test reconstruction and conversion with the encoders used by playback workers.")}
    ${devReq(readiness,"dolby_vision_fel_reencode","dv_fel_bitrate_quality","Quality at delivery bitrates","Compare picture quality at delivery bitrates with the existing conversion.")}
    ${devReq(readiness,"dolby_vision_fel_reencode","dv_fel_physical_playback","Physical playback validation","Test Profile 8.1 output, startup, seeking, fallback and sustained playback on supported Dolby Vision devices.")}
    </div></details>
    <div class="err" id="dv-fel-reencode-error" role="alert"></div>${setCardFoot("saveDolbyVisionFelReencode")}`,{id:"dv-fel-reencode-card"});
}
async function saveDolbyVisionFelReencode(btn){
  const card=document.getElementById("dv-fel-reencode-card");
  const revision=Number(card&&card.dataset?card.dataset.revision||0:0);
  const err=document.getElementById("dv-fel-reencode-error");if(err)err.textContent="";if(btn)btn.disabled=true;
  try{
    const saved=cacheSettings(await api("/settings",{method:"PUT",body:{dolby_vision_fel_reencode:(/** @type {HTMLInputElement} */ (document.getElementById("dv-fel-reencode"))).checked}}));
    if(!card||document.getElementById("dv-fel-reencode-card")!==card)return;
    if(Number(card.dataset&&card.dataset.revision||0)!==revision){toast("Earlier preference saved; newer edit remains unsaved");return;}
    card.outerHTML=dolbyVisionFelReencodeCard(saved,DEVELOPER_READINESS);
    toast("FEL preservation preference saved; applies to new playback decisions");
  }catch(error){if(err)err.textContent=error.message||String(error);}finally{if(btn)btn.disabled=false;}
}
// F+ curves (FEL-RPU-REFIT-BUILD.md): one switch per client platform the
// server can tell apart (playback_control::ClientPlatform). Any one on lets
// nodes fit Profile 7 FEL titles in the background; copy playback (milestone
// 4) serves the curves only to the platforms switched on.
const DV_REFIT_PLATFORMS=[["web","Web"],["apple","Apple"],["android","Android"],["linux","Linux (plurx Player)"]];
function dolbyVisionRefitCard(settings,readiness){
  const rows=DV_REFIT_PLATFORMS.map(([key,label])=>togRow(`dv-refit-${key}`,`Serve F+ curves to ${label} clients`,"Default off.",!!settings[`dolby_vision_refit_${key}`])).join("");
  return setCard(`${cardHead("Dolby Vision F+ curves","Fit each Profile 7 FEL title's Profile 8.1 mapping so copy playback carries its enhancement layer's effect.","")}
    ${rows}
    <details class="setdetails"><summary>Details</summary><div class="setdetails-body">
    <p class="hint">With any switch on, nodes fit Profile 7 FEL titles in the background, beside playback, and resume where they stopped when a viewer needs the capacity. A failed or cancelled title is not fitted again until its source changes or you retry it in Activity. Readiness never prevents saving.</p>
    <p><button class="ghost sm" id="dv-refit-spool-clear" onclick="clearDolbyVisionRefitSpool(this)">Delete this node's spool</button></p>
    ${devReq(readiness,"dolby_vision_refit_apple","refit_helper","Helper on this node","Whether this node's DV processing bundle supports --refit-stats.")}
    ${devReq(readiness,"dolby_vision_refit_apple","refit_coverage","Titles fitted","How many Profile 7 FEL titles have a curve table for their current source.")}
    ${devReq(readiness,"dolby_vision_refit_apple","refit_clients","Clients that apply the mapping","What each client platform was measured to do with a served 8.1 mapping.")}
    ${devReq(readiness,"dolby_vision_refit_apple","refit_spool","Statistics spool on this node","The node-local helper output fits are solved from, kept so a new fit method need not decode again.")}
    </div></details>
    <div class="err" id="dv-refit-error" role="alert"></div>${setCardFoot("saveDolbyVisionRefit")}`,{id:"dv-refit-card"});
}
async function saveDolbyVisionRefit(btn){
  const card=document.getElementById("dv-refit-card");
  const revision=Number(card&&card.dataset?card.dataset.revision||0:0);
  const err=document.getElementById("dv-refit-error");if(err)err.textContent="";if(btn)btn.disabled=true;
  try{
    /** @type {Record<string, unknown>} */
    const body={};
    for(const [key] of DV_REFIT_PLATFORMS)body[`dolby_vision_refit_${key}`]=(/** @type {HTMLInputElement} */ (document.getElementById(`dv-refit-${key}`))).checked;
    const saved=cacheSettings(await api("/settings",{method:"PUT",body}));
    if(!card||document.getElementById("dv-refit-card")!==card)return;
    if(Number(card.dataset&&card.dataset.revision||0)!==revision){toast("Earlier preference saved; newer edit remains unsaved");return;}
    card.outerHTML=dolbyVisionRefitCard(saved,DEVELOPER_READINESS);
    toast("F+ curve preferences saved");
  }catch(error){if(err)err.textContent=error.message||String(error);}finally{if(btn)btn.disabled=false;}
}
async function clearDolbyVisionRefitSpool(btn){
  const err=document.getElementById("dv-refit-error");if(err)err.textContent="";if(btn)btn.disabled=true;
  try{
    const done=await api("/developer/dv-refit/spool",{method:"DELETE"});
    toast(`Deleted ${Number(done&&done.removed||0)} spool files on this node`);
  }catch(error){if(err)err.textContent=error.message||String(error);}finally{if(btn)btn.disabled=false;}
}
function displayTargetHdr10Card(settings,readiness){
  return setCard(`${cardHead("Display-targeted HDR10-E / SDR","Map each shot to the viewer's display with Dolby display management and the title's creative trims.")}
    ${togRow("dv-display-target","Display-targeted HDR10-E / SDR","Default off. New HDR10-E sessions use a supported peak; explicit SDR displays use 100-nit BT.709 gamma 2.4. Unknown HDR peaks keep the master grade; ineligible SDR titles keep ordinary tone mapping.",!!settings.dolby_vision_display_target)}
    <details class="setdetails"><summary>Details</summary><div class="setdetails-body">
    ${devReq(readiness,"dolby_vision_display_target","dv_target_helper","Helper installed and HDR10-E enabled","Readings describe this node and never disable this switch or its Save.")}
    ${devReq(readiness,"dolby_vision_display_target","dv_target_peak","Client peak reports","Platform and viewer reports select the same bucket; the source is attribution only.")}
    ${devReq(readiness,"dolby_vision_display_target","dv_target_scan","Complete-title L1 scan","A whole title must have valid L1; missing facts keep the existing HDR master or ordinary SDR route.")}
    ${devReq(readiness,"dolby_vision_display_target","dv_target_cache","Bucket storage on this node","Targeted playback renders live. Pre-encodes and retained VOD stay master-only. Private roots retain existing reader and reservation fences.")}
    </div></details>
    <div class="err" id="dv-display-target-error" role="alert"></div>${setCardFoot("saveDisplayTargetHdr10")}`,{id:"dv-display-target-card"});
}
async function saveDisplayTargetHdr10(btn){
  const card=document.getElementById("dv-display-target-card");
  const revision=Number(card&&card.dataset?card.dataset.revision||0:0);
  const err=document.getElementById("dv-display-target-error");if(err)err.textContent="";if(btn)btn.disabled=true;
  try{
    const saved=cacheSettings(await api("/settings",{method:"PUT",body:{dolby_vision_display_target:(/** @type {HTMLInputElement} */ (document.getElementById("dv-display-target"))).checked}}));
    if(!card||document.getElementById("dv-display-target-card")!==card)return;
    if(Number(card.dataset&&card.dataset.revision||0)!==revision){toast("Earlier preference saved; newer edit remains unsaved");return;}
    card.outerHTML=displayTargetHdr10Card(saved,DEVELOPER_READINESS);
    toast("Display targeting saved; applies to new playback");
  }catch(error){if(err)err.textContent=error.message||String(error);}finally{if(btn)btn.disabled=false;}
}

// Complete-output preparation queued by VOD starts. Three-valued, so it has
// its own selector rather than a readiness `setting` (the switch walk PUTs
// booleans). Off by default: one play must not start a whole-title encode.
function outputPreparationCard(settings,readiness){
  const mode=["off","copy","copy_and_encoded"].includes(settings.vod_output_preparation)?settings.vod_output_preparation:"off";
  const opt=(v,label)=>`<option value="${v}"${mode===v?" selected":""}>${label}</option>`;
  return setCard(`${cardHead("Complete-output preparation","Prepare a reusable copy or encode of a title after a VOD play.",mode==="off"?`<span class="pill">off</span>`:`<span class="pill warn">${esc(mode)}</span>`)}
    <label class="tog" for="vod-output-preparation"><span>What a VOD start may queue<small>Off queues nothing. Copy queues remux preparation. Copy and encoded also queues a whole-title background encode. Turning a kind off cancels its queued jobs within a minute.</small></span><select id="vod-output-preparation">${opt("off","Off")}${opt("copy","Copy")}${opt("copy_and_encoded","Copy and encoded")}</select></label>
    <details class="setdetails"><summary>Details</summary><div class="setdetails-body">
    ${devReq(readiness,"output_preparation","output_budget","A retained-output budget","Preparations publish into the retained registry, bounded by the cache budget (unset is 50 GB).")}
    ${devReq(readiness,"output_preparation","output_jobs","Queued and running preparation","Every job is in Activity › Work, filtered by group, with a Cancel.")}
    ${devReq(readiness,"output_preparation","output_node_idle","This node's background encoder is idle","A claimed preparation yields to foreground and offline work.")}
    ${devReq(readiness,"output_preparation","output_stop","What Stop in Activity does","Stop cancels the preparation running on the node that answers; the next play of the title may queue it again.")}
    </div></details>
    <div class="err" id="vod-output-preparation-error" role="alert"></div>${setCardFoot("saveOutputPreparation")}`,{id:"vod-output-preparation-card"});
}
async function saveOutputPreparation(btn){
  const err=document.getElementById("vod-output-preparation-error");if(err)err.textContent="";btn.disabled=true;
  try{
    const saved=cacheSettings(await api("/settings",{method:"PUT",body:{vod_output_preparation:/** @type {HTMLSelectElement} */(document.getElementById("vod-output-preparation")).value}}));
    const card=document.getElementById("vod-output-preparation-card");if(card)card.outerHTML=outputPreparationCard(saved,DEVELOPER_READINESS);
  }catch(error){if(err)err.textContent=error.message;}finally{btn.disabled=false;}
}
function vodReorderCard(settings){
  return setCard(`${cardHead("Reordered VOD frames","Allow two B-frames in software x264 VOD encodes.","")}
    ${togRow("vod-reorder","Enable reordered VOD frames","Saves the requested recipe directly. Other encoders retain their existing frame order.",Number(settings.vod_reorder_frames)===2)}
    <details class="setdetails"><summary>Details</summary><div class="setdetails-body">
    ${devStaticReq("Supported encoder","software x264","Hardware encoder qualification is separate. Reordered frames require both decode and presentation timestamps in the VOD fragments.","")}
    ${devStaticReq("Physical-client qualification","pending","Browser and native-client presentation continuity and measured compression receipts remain to be recorded.","warn")}
    </div></details>
    <div class="err" id="vod-reorder-error" role="alert"></div>${setCardFoot("saveVodReorder")}`,{id:"vod-reorder-card"});
}
async function saveVodReorder(btn){
  const err=document.getElementById("vod-reorder-error");if(err)err.textContent="";btn.disabled=true;
  try{
    const saved=cacheSettings(await api("/settings",{method:"PUT",body:{vod_reorder_frames:(/** @type {HTMLInputElement} */ (document.getElementById("vod-reorder"))).checked?2:0}}));
    const card=document.getElementById("vod-reorder-card");if(card)card.outerHTML=vodReorderCard(saved);
  }catch(error){if(err)err.textContent=error.message;}finally{btn.disabled=false;}
}
function jellyfinCompatibilityCard(settings,readiness){
  const on=!!settings.jellyfin_compatibility_enabled;
  const connection=new URL("/jellyfin",window.location.href).href;
  const host=window.location.hostname;
  return setCard(`${cardHead("Jellyfin client compatibility","Connect the tested Infuse and Jellyfin Android TV clients to this server.",`<span class="pill${on?" ok":""}">${on?"enabled":"off"}</span>`)}
    <label class="checkrow"><input type="checkbox" id="jellyfin-compatibility-enabled" ${on?"checked":""}><span>Allow Jellyfin clients</span></label>
    <p class="hint">In the client, enter just this server's address: <code>${esc(host)}</code>. Jellyfin clients add their standard port (8096) themselves. If port 8096 is not reachable, use <code>${esc(connection)}</code>, which always works. Sign in with a Plurx account.</p>
    <details class="setdetails"><summary>Details</summary><div class="setdetails-body">
    <p class="hint">Library posters and backdrops are served without sign-in while this is on: anyone who has an artwork link can read that image. A direct-play link for one title chosen after sign-in also works without a login header; it expires within 24 hours and stops working when playback stops or the login is revoked. Everything else requires sign-in.</p>
    ${devReq(readiness,"jellyfin_compatibility","client_qualification","Pinned clients qualified","The complete browsing, playback, track and recovery matrix must pass on the frozen candidate.")}
    ${devReq(readiness,"jellyfin_compatibility","standard_port","Reachable by host alone","Jellyfin clients given only a host connect to port 8096 at the server root.")}
    <p class="devcheck-note">Readiness is advisory. Your saved choice controls the connection surface.</p></div></details>
    <div class="err" id="jellyfin-compatibility-error" role="alert"></div>${setCardFoot("saveJellyfinCompatibility")}`,{id:"jellyfin-compatibility-settings"});
}
async function saveJellyfinCompatibility(btn){
  const err=document.getElementById("jellyfin-compatibility-error");if(err)err.textContent="";
  if(btn)btn.disabled=true;
  try{
    cacheSettings(await api("/settings",{method:"PUT",body:{jellyfin_compatibility_enabled:(/** @type {HTMLInputElement} */ (document.getElementById("jellyfin-compatibility-enabled"))).checked}}));
    toast("Jellyfin compatibility saved");if(btn)setCardSaved(btn);
  }catch(error){if(err)err.textContent=error.message;if(btn)btn.disabled=false;}
}

const AI_SUBTITLE_MODES=[["auto","Auto · only for foreign audio"],["always","Always"],["off","Off"]];
const AI_SUBTITLE_QUALITIES=[["fast","Fast"],["balanced","Balanced"],["best","Best"]];
const AI_SUBTITLE_LABELS={ready:"Ready",downloading:"Preparing",failed:"Failed",unsupported:"Unavailable",unknown:"Status unavailable"};
const AI_SUBTITLE_REASONS={
  engine_unavailable:"This server has no compatible subtitle engine.",
  insufficient_memory:"This server needs more available memory.",
  insufficient_disk:"This server needs more disk space.",
  model_download_failed:"The model download failed. The server will retry.",
  model_self_test_failed:"The model did not pass its test. The server will retry."
};
function aiSubtitleReadiness(readiness){
  const counts=readiness?.summary;
  if(!counts?.nodes)return "<p>Server readiness is unavailable.</p>";
  return `<div class="tog"><span>Ready on ${counts.ready} of ${counts.nodes} servers</span>
    <button type="button" class="ghost sm" onclick="refreshAiSubtitleReadiness()">Refresh status</button></div>
    <details><summary>Server details</summary>
    ${(readiness.nodes||[]).map(node=>`<div class="tog"><span>${esc(node.label)}${node.cores?` · ${node.cores} cores`:""}${node.gpu?` · ${esc(node.gpu)}`:""}<small>${esc(AI_SUBTITLE_REASONS[node.reason]||"")}</small></span><span>${esc(AI_SUBTITLE_LABELS[node.state]||"Status unavailable")}${node.tested_at_ms&&node.state==="ready"?` · tested ${esc(new Date(node.tested_at_ms).toLocaleDateString())}`:""}</span></div>`).join("")}</details>`;
}
function aiSubtitleQualityControl(selected){
  const details={fast:"Starts faster on busy servers.",balanced:"Uses a wider search for live subtitles.",
    best:"Uses the larger model for item requests and ahead-of-time work."};
  return `<fieldset class="tog ai-subtitle-quality"><legend>AI quality</legend>
    <div class="ai-subtitle-quality-options">${AI_SUBTITLE_QUALITIES.map(([value,label])=>
      `<label><input type="radio" name="ai-subtitle-quality" value="${value}"${value===selected?" checked":""}>
        <span>${label}</span></label>`).join("")}</div>
    <small>${esc(details[selected]||"")}</small></fieldset>`;
}
function aiSubtitleSettingsPanel(prefs,settings){
  const language=LANG_CHOICES.some(([code])=>code===prefs.language)
    ?LANG_CHOICES:[...LANG_CHOICES,[prefs.language,prefs.language]];
  const personal=setCard(`${cardHead("Defaults","Applies to playback on your account.")}
    ${togSelect("subtitle-preferred-language","Subtitle language","",language,prefs.language)}
    ${togSelect("subtitle-preferred-mode","Show subtitles","",AI_SUBTITLE_MODES,prefs.mode)}
    ${setCardFoot("saveAiSubtitlePreferences")}`,{id:"subtitle-preferences"});
  if(!ME?.is_admin)return setHead("Subtitles","")+personal;
  return `${setHead("Subtitles","")}${personal}
    ${setCard(`${cardHead("When a title has no English subtitles","")}
    ${togRow("ai-subtitle-download","Download a match","From OpenSubtitles.",settings.download_match)}
    <div class="tog"><span>OpenSubtitles account</span><button type="button" class="ghost sm" onclick="openSubtitleProvider(this)">Account</button></div><div id="subtitle-provider-form"></div>
    ${togRow("ai-subtitle-text","Translate its other subtitles","Uses a text track the title already has.",settings.translate_text)}
    ${togRow("ai-subtitle-audio","Create them from the audio","Creates English subtitles from the soundtrack.",settings.from_audio)}
    ${togSelect("ai-subtitle-when","Do this","",[[0,"When someone turns subtitles on"],[1,"Also ahead of time for new titles"]],Number(settings.ahead_of_time))}
    ${togSelect("ai-subtitle-who","Who can start AI subtitles","",[["everyone","Everyone"],["admins","Admins only"]],settings.who)}
    ${aiSubtitleQualityControl(settings.quality)}
    <div id="ai-subtitle-readiness">${aiSubtitleReadiness(settings.readiness)}</div>
    ${setCardFoot("saveAiSubtitleSettings")}`,{id:"ai-subtitle-settings"})}`;
}
async function refreshAiSubtitleReadiness(){
  const mount=document.getElementById("ai-subtitle-readiness");
  if(!mount)return;
  try{
    const settings=await api("/ai-subtitles/settings");
    if(!mount.isConnected)return;
    const open=mount.querySelector("details")?.open;
    mount.innerHTML=aiSubtitleReadiness(settings.readiness);
    const details=mount.querySelector("details");if(details)details.open=!!open;
  }catch(error){if(mount.isConnected)toast(error.message);}
}
async function saveAiSubtitlePreferences(button){
  const card=button.closest(".setcard"), edit=card.dataset.revision;
  button.disabled=true;
  try{
    const saved=await api("/ai-subtitles/preferences",{method:"PUT",body:{
      language:/** @type {HTMLSelectElement} */(document.getElementById("subtitle-preferred-language")).value,
      mode:/** @type {HTMLSelectElement} */(document.getElementById("subtitle-preferred-mode")).value
    }});
    if(!card.isConnected)return;
    SETTINGS_DATA.subtitlePreferences=saved;
    if(card.dataset.revision===edit)setCardSaved(button);
  }catch(error){if(card.isConnected){button.disabled=false;toast(error.message);}}
}
async function saveAiSubtitleSettings(button){
  const card=button.closest(".setcard"), edit=card.dataset.revision;
  const current=SETTINGS_DATA.aiSubtitles;
  button.disabled=true;
  try{
    const value=id=>/** @type {HTMLSelectElement} */(document.getElementById("ai-subtitle-"+id)).value;
    const checked=id=>/** @type {HTMLInputElement} */(document.getElementById("ai-subtitle-"+id)).checked;
    const saved=await api("/ai-subtitles/settings",{method:"PUT",body:{
      version:current.version,expected_revision:current.revision,
      download_match:checked("download"),translate_text:checked("text"),from_audio:checked("audio"),
      ahead_of_time:value("when")==="1",who:value("who"),
      quality:/** @type {HTMLInputElement} */(card.querySelector('input[name="ai-subtitle-quality"]:checked')).value
    }});
    if(!card.isConnected)return;
    SETTINGS_DATA.aiSubtitles={...current,...saved};
    if(card.dataset.revision===edit)setCardSaved(button);
    void refreshAiSubtitleReadiness();
  }catch(error){
    if(card.isConnected){button.disabled=false;toast(error.message);}
  }
}
