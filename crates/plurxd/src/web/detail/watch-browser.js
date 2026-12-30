"use strict";
// The watch page beside and below the picture: the title panel with its
// media ledger, the chapter rail, and the episode browser. The player owns
// playback; this file only reads it (PLAYER) and asks it for things (seekTo,
// switchAudio, setSub).
//
// Folds — the chapter rail and the Audio / Subtitles rows — remember their
// state per browser the way the player size does. A folded track row shows
// the selected track and a count, because a file can carry a dozen tracks
// and the row must not grow the panel past the picture.
const WATCH_FOLD_KEY="plurx_watch_folds";
function watchFolds(){
  if(WATCH&&WATCH.folds)return WATCH.folds;
  let saved={};
  try{saved=JSON.parse(localStorage.getItem(WATCH_FOLD_KEY)||"{}")||{};}catch(e){saved={};}
  const folds={rail:saved.rail!==false,audio:saved.audio===true,subs:saved.subs===true};
  if(WATCH)WATCH.folds=folds;
  return folds;
}
function watchToggleFold(which){
  const folds=watchFolds();
  folds[which]=!folds[which];
  try{localStorage.setItem(WATCH_FOLD_KEY,JSON.stringify(folds));}catch(e){}
  if(which==="rail")watchRenderChapters();else watchRenderLedger();
}
function watchCurrentFile(){
  if(!WATCH?.page)return null;
  return WATCH.page.files.find(f=>String(f.id)===String(PLAYER?.fileId))||WATCH.page.playable||null;
}
// The item or Shared title the panel, band and info dialog describe.
function watchTitlePage(){ return WATCH?.page||WATCH?.shared||null; }
function watchMetaLine(page){
  const m=page.meta;
  const facts=[m.show,m.season!=null?`S${String(m.season).padStart(2,"0")}E${String(m.episode).padStart(2,"0")}`:null,m.year,m.runtime_ms?fmtDur(m.runtime_ms):null].filter(Boolean).map(esc);
  const left=Math.max(0,(page.runtime||0)-(WATCH?.accepted?pbPosSec()*1000:0));
  if(page.runtime)facts.push(`<b class="watch-remaining">${esc(fmtDur(left))} left</b>`);
  return facts.join(" · ");
}
// The same block feeds the compact side panel and the wide band under the
// rail; CSS shows whichever the state calls for.
function watchTitleHtml(){
  const page=watchTitlePage();
  const next=page.item.kind==="episode"?`<div class="watch-actions"><button type="button" class="ghost watch-play-next" onclick="playNextEpisode()">Play next</button></div>`:"";
  return `<span class="watch-np-kicker">${WATCH.accepted?"Now playing":"Starting"}</span><h2>${esc(page.item.title)}</h2><p class="watch-meta">${watchMetaLine(page)}</p><div class="vbadges" data-watch-facts>${WATCH.accepted?playerFactBadges():""}</div><p class="watch-synopsis">${esc(page.meta.overview||"")}</p>${next}`;
}
// The heading is the item page's breadcrumb. It is re-rendered with the
// title, because playing another episode from the grid changes the last
// crumb and the season above it.
function watchHeadHtml(){
  if(!WATCH.page)return pageHead(WATCH.shared.crumbs);
  const page=WATCH.page;
  const trail=[{href:"#/",label:"Home"}]
    .concat(NAV_ORIGIN?[{href:NAV_ORIGIN.href,label:NAV_ORIGIN.label}]:[])
    .concat((page.ancestors||[]).map(a=>({href:`#/item/${exactWireId(a)}`,label:a.title})))
    .concat([{label:page.item.title}]);
  return pageHead(trail);
}
// Refresh only the facts. Replacing the title or ledger here would detach
// focused track controls, subtitle forms or the open title-info dialog.
function watchRefreshFactBadges(){
  if(!watchTitlePage())return;
  const html=WATCH.accepted?playerFactBadges():"";
  for(const node of document.querySelectorAll("#watch-title [data-watch-facts], #watch-band-title [data-watch-facts], #watch-details [data-watch-facts]")){
    if(node.innerHTML!==html)node.innerHTML=html;
  }
}
function watchRenderTitle(){
  if(!watchTitlePage())return;
  const html=watchTitleHtml();
  const head=document.getElementById("watch-head");if(head)head.innerHTML=watchHeadHtml();
  const title=document.getElementById("watch-title");if(title)title.innerHTML=html;
  const band=document.getElementById("watch-band-title");if(band)band.innerHTML=html;
  watchRenderLedger();
}
// Which stream the player is on right now, by container stream index, or the
// file's default when nothing is playing yet.
function watchSelectedAudio(file){
  if(PLAYER&&PLAYER.audio&&PLAYER.curAudio>=0){const t=PLAYER.audio[PLAYER.curAudio];if(t)return t.index;}
  const d=file.playback_defaults?.audio;return d&&d.selected_index!=null?d.selected_index:-1;
}
function watchSelectedSub(file){
  if(PLAYER){if(PLAYER.burnedSub!=null)return PLAYER.burnedSub;if(PLAYER.curSub!=null)return PLAYER.curSub;}
  const d=file.playback_defaults?.subtitle;return d&&d.selected_index!=null?d.selected_index:-1;
}
function watchTrackChip(label,on,action,title){
  const cls=`trk${on?" on":""}`;
  if(!action)return `<span class="${cls}" ${title?`title="${esc(title)}"`:""}>${esc(label)}</span>`;
  return `<button type="button" class="${cls}" ${action} aria-pressed="${on?"true":"false"}">${esc(label)}</button>`;
}
function watchFoldButton(which,open){
  return `<button type="button" class="watch-fold" data-watch-fold="${which}" aria-expanded="${open?"true":"false"}" aria-label="${open?"Show only the selected track":"Show every track"}">${open?"▴":"▾"}</button>`;
}
function watchTrackRow(which,tracks,selected,label,offChip){
  const open=!!watchFolds()[which];
  const chips=[];
  if(offChip)chips.push(offChip(selected<0));
  tracks.forEach(t=>chips.push(label(t,t.index===selected)));
  if(open||chips.length<=1)return `<div class="watch-trks">${chips.join("")}${chips.length>1?watchFoldButton(which,true):""}</div>`;
  const chosen=tracks.find(t=>t.index===selected);
  const current=chosen?label(chosen,true):offChip?offChip(true):label(tracks[0],false);
  const rest=tracks.filter(t=>t!==(chosen||(offChip?null:tracks[0])));
  const names=rest.slice(0,3).map(t=>langName(t.language)||"Untagged");
  const summary=which==="audio"
    ?`<b>${rest.length}</b> more`
    :`<b>${tracks.length}</b> available${names.length?" · "+esc(names.join(", "))+(rest.length>names.length?` +${rest.length-names.length}`:""):""}`;
  return `<div class="watch-trks">${current}<button type="button" class="watch-trkmore" data-watch-fold="${which}">${summary}</button>${watchFoldButton(which,false)}</div>`;
}
function watchDeliveryRow(f){
  const p=PLAYER;
  if(WATCH?.accepted&&p&&String(p.fileId)===String(f.id)&&playbackOwnsAttachedMedia(p)){
    if(p.sessionId&&p.vod)return `<span class="mode-chip vod">VOD HLS</span><span class="mode-detail">Attached fixed, seekable timeline</span>`;
    if(p.sessionId)return `<span class="mode-chip live">Live HLS</span><span class="mode-detail">Attached rolling timeline</span>`;
    const label=p.method==="direct"?"Direct play":p.method==="remux"?"Progressive remux":"Playback";
    return `<span class="mode-chip">${label}</span><span class="mode-detail">Attached delivery</span>`;
  }
  const s=f.vod_index_status;
  if(s==="indexed")return `<span class="mode-chip vod">VOD analysis ready</span><span class="mode-detail">File capability · next open chooses delivery</span>`;
  if(s==="partial")return `<span class="mode-chip vod">VOD analysis partly ready</span><span class="mode-detail">File capability · some delivery routes</span>`;
  if(s==="pending")return `<span class="mode-chip">VOD analysis pending</span><span class="mode-detail">${f.vod_index_refusal?esc(f.vod_index_refusal):"File capability · analysis pending"}</span>`;
  if(s==="refused")return `<span class="mode-chip">VOD analysis refused</span><span class="mode-detail">${f.vod_index_refusal?esc(f.vod_index_refusal):"Analysis unavailable"}</span>`;
  if(s==="unsupported")return `<span class="mode-chip">VOD analysis unavailable</span><span class="mode-detail">This codec cannot use the VOD indexer</span>`;
  return "";
}

function watchLedgerHtml(){
  const f=watchCurrentFile();if(!f)return "";
  const vid=[f.video_codec&&f.video_codec.toUpperCase(),(f.width&&f.height)?`${f.width}×${f.height}`:null,f.bit_depth?`${f.bit_depth}-bit`:null,(f.hdr_format||f.hdr||(f.video_codec?"SDR":null)),fmtMbps(f.bitrate)].filter(Boolean).join(" · ");
  const auds=f.audio_streams||[],subs=f.subtitle_streams||[];
  const playing=!!(PLAYER&&WATCH?.accepted);
  const offered=kind=>new Set(((PLAYER&&PLAYER[kind])||[]).map(t=>t.index));
  const audioOffered=offered("audio"),subOffered=offered("subs");
  const selA=watchSelectedAudio(f),selS=watchSelectedSub(f);
  const audioLabel=(a,on)=>watchTrackChip(audioFactLabel(a),on,playing&&audioOffered.has(a.index)?`data-watch-audio="${a.index}"`:null,playing?"Not offered for this playback":"Starts when playback does");
  const subLabel=(s,on)=>watchTrackChip(subFactLabel(s)+(s.ai?" · AI":""),on,playing&&subOffered.has(s.index)?`data-watch-sub="${s.index}"`:null,playing?"Not offered for this playback":"Starts when playback does");
  const translated=typeof translationSelected==="function"&&translationSelected(PLAYER);
  const offChip=on=>watchTrackChip("Off",on&&!translated,playing?'data-watch-sub="-1"':null);
  const delivery=watchDeliveryRow(f);
  const file=[f.container&&f.container.toUpperCase(),fmtSize(f.size),fmtDur(f.duration_ms)].filter(Boolean).join(" · ");
  return `<dl class="watch-ledger">
    ${vid?`<dt>Video</dt><dd>${esc(vid)}</dd>`:""}
    <dt>Audio</dt><dd>${auds.length?watchTrackRow("audio",auds,selA,audioLabel,null):"None"}</dd>
    ${(subs.length||f.video_codec)?`<dt>Subtitles</dt><dd>${translated?watchTrackChip(watchAiCaptionLabel(),true,null):""}${watchTrackRow("subs",subs,selS,subLabel,offChip)}${typeof aiCaptionItemMarkup==="function"?aiCaptionItemMarkup(f):""}${watchTranslationAction(f)}</dd>`:""}
    ${delivery?`<dt>Delivery</dt><dd>${delivery}</dd>`:""}
    <dt>File</dt><dd><span class="watch-fn">${esc(f.filename||"")}</span>${file?`<span class="watch-fmeta">${esc(file)}</span>`:""}</dd></dl>`;
}
// One binder for every place the ledger renders — the side panel, the wide
// band and the ⓘ dialog — so a chip is a control wherever it appears.
function watchBindLedger(node){
  if(typeof aiCaptionBindItem==="function")aiCaptionBindItem(node,watchCurrentFile());
  node.querySelectorAll("[data-watch-audio]").forEach(b=>b.addEventListener("click",()=>{
    const want=Number(b.dataset.watchAudio);const i=(PLAYER?.audio||[]).findIndex(t=>t.index===want);
    if(i>=0&&i!==PLAYER.curAudio)switchAudio(i);
  }));
  node.querySelectorAll("[data-watch-sub]").forEach(b=>b.addEventListener("click",()=>{
    const want=Number(b.dataset.watchSub),f=watchCurrentFile();
    // Re-applying the selected subtitle is not a no-op in the player: a
    // burned track would start a fresh transcode. Refuse it here.
    if(PLAYER&&f&&(want!==watchSelectedSub(f)||(typeof translationSelected==="function"&&translationSelected(PLAYER))))setSub(want);
  }));
  node.querySelectorAll("[data-watch-translate]").forEach(b=>b.addEventListener("click",()=>watchTranslateSubtitles(b)));
  node.querySelectorAll("[data-watch-text-translate]").forEach(b=>b.addEventListener("click",()=>watchTranslateTextSubtitles(b)));
  node.querySelectorAll("[data-watch-generate]").forEach(b=>b.addEventListener("click",()=>watchGenerateSubtitles(b)));
  node.querySelectorAll("[data-watch-fold]").forEach(b=>b.addEventListener("click",()=>watchToggleFold(b.dataset.watchFold)));
}
function watchGenerationAction(file){
  return watchCanGenerateSubtitles(file)?`<button type="button" class="ghost sm" data-watch-generate="${esc(String(file.id))}">Generate complete subtitles</button>`:"";
}
function watchCanGenerateSubtitles(file){
  return !!(ME?.is_admin&&file?.available&&file.video_codec&&playbackFileContextForFile(file).source_ref.kind==="local");
}
// The side ledger, wide ledger and title-info dialog mirror track facts. Job
// state belongs to one mount outside all three, so their refreshes cannot
// disconnect an open form, interrupt polling or steal focus from its controls.
function watchRenderSubtitleGeneration(){
  const mount=/** @type {HTMLElement & {_subtitleFileKey?:string|null}} */ (document.getElementById("watch-subtitle-generation"));if(!mount)return;
  const file=watchCurrentFile(),key=watchCanGenerateSubtitles(file)?playbackFileKey(playbackFileContextForFile(file)):null;
  if(mount._subtitleFileKey===key)return;
  mount._subtitleFileKey=key;mount.hidden=!key;
  mount.innerHTML=key?`<div id="subtitle-generate-${esc(String(file.id))}" tabindex="-1" role="status" aria-live="polite"></div>`:"";
}
async function watchGenerateSubtitles(button){
  const file=watchCurrentFile();if(!watchCanGenerateSubtitles(file)||button.dataset.watchGenerate!==String(file.id))return;
  const owner=WATCH,dialog=button.closest("dialog");if(dialog?.open)dialog.close();
  if(WATCH.mode==="full"){
    if(document.fullscreenElement&&document.exitFullscreen){try{await document.exitFullscreen();}catch(error){return;}}
    else if(isFullscreenAnywhere()){exitFullscreenAnywhere();return;}
    if(WATCH!==owner||watchCurrentFile()!==file)return;
    watchReturnBrowser();
  }
  watchRenderSubtitleGeneration();
  const panel=subtitleGenerationPanel(String(file.id));if(!panel)return;
  panel.focus({preventScroll:true});panel.scrollIntoView({block:"nearest"});
  await generateSubtitles(String(file.id),button);
  if(panel.isConnected&&subtitleGenerationPanel(String(file.id))===panel)panel.querySelector("select")?.focus({preventScroll:true});
}
function watchRenderLedger(){
  if(!WATCH?.page)return;
  watchRenderSubtitleGeneration();
  if(typeof translationWatchChanged==="function")translationWatchChanged();
  if(typeof textTranslationWatchChanged==="function")textTranslationWatchChanged();
  if(typeof sharedCaptionWatchChanged==="function")sharedCaptionWatchChanged();
  const html=watchLedgerHtml();
  // A re-render replaces the control that had focus; put focus back on the
  // same control so a keyboard fold or switch does not drop to <body>.
  const active=document.activeElement,focusedHost=active&&active.closest&&active.closest(".watch-ledger-host"),keep=focusedHost?["watchAudio","watchSub","watchFold","watchGenerate","watchTranslate","watchTextTranslate"].map(k=>active.dataset[k]!=null?`[data-${k.replace(/[A-Z]/g,m=>"-"+m.toLowerCase())}="${active.dataset[k]}"]`:null).find(Boolean):null;
  for(const id of ["watch-ledger","watch-band-ledger"]){
    const node=document.getElementById(id);if(!node)continue;
    node.innerHTML=html;
    watchBindLedger(node);
    if(keep&&focusedHost===node){const again=node.querySelector(keep);if(again)again.focus({preventScroll:true});}
  }
  const f=watchCurrentFile();
  WATCH.ledgerSig=f?`${watchSelectedAudio(f)}|${watchSelectedSub(f)}|${WATCH.accepted}|${PLAYER?.sessionId||""}|${PLAYER?.vod||false}|${PLAYER?.method||""}|${PLAYER?._mediaAttachmentOrdinal||0}`:"";
}
// The player bar's ⓘ in the compact and wide states. The facts are on the
// page, but the transport row is pinned by the surface contract, so the
// button stays and shows the same panel as a dialog.
function watchShowTitleInfo(){
  const d=document.getElementById("watch-details");
  if(!d||!watchTitlePage())return;
  d.innerHTML=`<button class="ghost" onclick="this.closest('dialog').close()">Close title info</button><div class="watch-title">${watchTitleHtml()}</div>${WATCH.page?`<div class="watch-ledger-host">${watchLedgerHtml()}</div>`:""}`;
  if(WATCH.page)watchBindLedger(d);d.showModal();
}
function watchToggleEpisodeRows(){
  if(!WATCH)return;
  WATCH.rows=!WATCH.rows;
  document.getElementById("watch-episodes").classList.toggle("watch-rows",WATCH.rows);
  const button=document.getElementById("watch-row-toggle");button.textContent=WATCH.rows?"Cards":"Rows";button.setAttribute("aria-pressed",String(WATCH.rows));
}
async function watchPlayEpisode(id,prepared=null){
  const w=WATCH;if(!w||w.accepted===String(id))return false;
  const load=++w.load;
  const attempt=PLAY_OPEN_GATE.begin("episode");
  const current=()=>WATCH===w&&w.load===load&&PLAY_OPEN_GATE.current(attempt);
  try{
    const page=await loadItem(id,current,prepared?.page);
    if(!current()||!page)return false;
    const pf=page.playable;
    if(!pf){toast("This episode has no available file.");return false;}
    if(w.accepted===exactWireId(page.item))return false;
    if(PLAYER?.fileId)reportProgress(PLAYER.fileId,false,PLAYER);
    const meta=playbackMetaFor(page,pf);meta._watchPage=page;
    await play(pf.id,page.item.title,page.playStart,pf.duration_ms||0,meta,attempt);
    return WATCH===w&&w.accepted===exactWireId(page.item);
  }catch(e){if(current())toast("Could not load this episode. Try again.");return false;}
}
async function watchLoadSeasons(page){
  const w=WATCH;
  const show=page.ancestors.find(a=>a.kind==="show"),season=page.ancestors.find(a=>a.kind==="season");
  if(!season)return;
  const lowerHost=document.getElementById("watch-lower");if(!lowerHost)return;
  lowerHost.hidden=false;
  // A fresh watch session starts folded; episode switches keep this DOM and
  // the viewer's current disclosure state, without touching playback.
  if(!document.getElementById("watch-episode-browser"))lowerHost.innerHTML='<details class="watch-episode-disclosure"><summary>Episodes</summary><div id="watch-episode-browser"></div></details>';
  const lower=document.getElementById("watch-episode-browser");
  lower.innerHTML='<p class="muted">Loading episodes…</p>';
  try{
    const showData=show?await api(`/items/${exactWireId(show)}`):null;
    if(WATCH!==w)return;
    const seasons=(showData?.children||[season]).filter(s=>s.kind==="season");
    lower.innerHTML=`<div class="watch-season"><button id="watch-row-toggle" class="ghost" onclick="watchToggleEpisodeRows()" aria-pressed="false">Rows</button><label>Season <select id="watch-season">${seasons.map(s=>`<option value="${esc(exactWireId(s))}" ${exactWireId(s)===exactWireId(season)?"selected":""}>${esc(s.title)}</option>`).join("")}</select></label></div><div id="watch-episodes" class="watch-episodes"></div>`;
    document.getElementById("watch-season").addEventListener("change",e=>watchSelectSeason(e.target.value));
    await watchSelectSeason(exactWireId(season));
  }catch(e){if(WATCH===w)lower.innerHTML='<p>Episodes could not load. <button onclick="watchLoadSeasons(WATCH.page)">Retry</button></p>';}
}
async function watchSelectSeason(id){
  const w=WATCH;if(!w)return;
  const load=++w.seasonLoad;
  const target=document.getElementById("watch-episodes");target.innerHTML='<p class="muted">Loading episodes…</p>';
  try{
    const data=await api(`/items/${id}`);
    if(WATCH!==w||load!==w.seasonLoad)return;
    w.episodes=(data.children||[]).filter(e=>e.kind==="episode");
    target.innerHTML=w.episodes.map(e=>{
      const id=exactWireId(e),art=e.backdrop||e.poster;
      return `<article class="watch-episode"><button class="watch-inspect" data-watch-details="${esc(id)}">${art?`<img src="${esc(tok(art))}" alt="" loading="lazy">`:'<span class="watch-art-fallback">▶</span>'}<strong>${esc(`E${e.episode_number||0} · ${e.title}`)}</strong><span class="muted">${e.watch?.watched?"✓ Watched":e.watch?.position_ms>3000&&e.runtime_ms?esc(fmtDur(Math.max(0,e.runtime_ms-e.watch.position_ms)))+" left":e.runtime_ms?esc(fmtDur(e.runtime_ms)):"Episode"}</span></button><button class="ghost" data-watch-play="${esc(id)}">Play</button></article>`;
    }).join("");
    target.querySelectorAll('[data-watch-details]').forEach(b=>b.addEventListener('click',()=>watchInspectEpisode(b.dataset.watchDetails)));
    target.querySelectorAll('[data-watch-play]').forEach(b=>b.addEventListener('click',()=>watchPlayEpisode(b.dataset.watchPlay)));
    watchRenderPlaying();
  }catch(e){if(WATCH===w&&load===w.seasonLoad)target.innerHTML='<p>Episodes could not load. Change season to retry.</p>';}
}
function watchRenderPlaying(){
  if(!WATCH)return;
  document.querySelectorAll('[data-watch-play]').forEach(b=>{const playing=b.dataset.watchPlay===WATCH.accepted;b.disabled=playing;b.textContent=playing?"Playing":(WATCH.episodes?.find(e=>exactWireId(e)===b.dataset.watchPlay)?.watch?.position_ms>3000?"Resume":"Play");b.closest('article')?.classList.toggle('playing',playing);});
}
function watchInspectEpisode(id){
  const e=WATCH?.episodes?.find(e=>exactWireId(e)===id);if(!e)return;
  const d=document.getElementById("watch-details");
  d.innerHTML=`<button class="ghost" data-remote-watch-close onclick="this.closest('dialog').close()">Close details</button><h2>${esc(e.title)}</h2><p>${esc(e.overview||"No synopsis available.")}</p><button data-watch-play="${esc(id)}">Play</button>`;
  const opener=/** @type {HTMLElement|null} */(document.activeElement),w=WATCH,elements=/** @type {HTMLButtonElement[]} */([d.querySelector('[data-remote-watch-close]'),d.querySelector('[data-watch-play]')]);
  const close=()=>{d.close();if(opener?.isConnected)opener.focus({preventScroll:true});else document.getElementById("pbplay")?.focus();};
  elements[0].onclick=close;
  elements[1].addEventListener('click',()=>{close();watchPlayEpisode(id);});watchRenderPlaying();d.showModal();
  cinemaRemoteOwnPresentation(d,"player",()=>WATCH===w&&w.episodes?.includes(e),close,[
    {id:"episode:close",element:elements[0],label:"Close details",activate:()=>{close();return "applied";}},
    {id:"episode:play:"+id,element:elements[1],label:"Play episode",activate:()=>{close();watchPlayEpisode(id);return "applied";}}
  ]);
}
// Chapters.
//
// A rail under the picture: a ruler whose segments are each chapter's share
// of the runtime with the playhead drawn across it, then a strip of
// thumbnails. Folded, the strip goes and the ruler moves into the header
// line, so the chapter map stays visible at one line of height.
function watchChapters(){
  const file=watchCurrentFile();
  return file?.chapters||[];
}
function watchChapterThumbUrl(file,i){
  return playbackFileUrl(playbackFileContextForFile(file),`chapters/${i}/thumb`);
}
function watchRulerHtml(chapters,totalMs,cls){
  if(!chapters.length||!totalMs)return "";
  const marks=chapters.slice(1).map(c=>`<em style="left:${(100*Math.min(1,Math.max(0,c.start_ms/totalMs))).toFixed(2)}%"></em>`).join("");
  return `<div class="watch-ruler${cls?" "+cls:""}" aria-hidden="true"><i data-watch-playhead style="width:0%"></i>${marks}</div>`;
}
function watchRenderChapters(){
  const w=WATCH;
  w?.cancelThumbs?.();
  if(!w?.page)return;
  const rail=document.getElementById("watch-rail");if(!rail)return;
  const chapters=w.page.item.kind==="episode"?[]:watchChapters();
  rail.hidden=!chapters.length;
  if(!chapters.length){rail.innerHTML="";return;}
  const file=watchCurrentFile();
  const open=!!watchFolds().rail;
  const totalMs=(file&&file.duration_ms)||w.page.runtime||0;
  rail.classList.toggle("watch-rail-open",open);
  rail.innerHTML=`<div class="watch-rail-head"><h2>Chapters</h2><span class="watch-rail-now muted"><b id="watch-chapter-now"></b> · ${chapters.length} chapters · <span id="watch-chapter-pos"></span></span>${open?"":watchRulerHtml(chapters,totalMs,"watch-ruler-mini")}<button type="button" class="watch-fold" data-watch-fold="rail" aria-expanded="${open?"true":"false"}" aria-label="${open?"Hide chapter thumbnails":"Show chapter thumbnails"}">${open?"▴":"▾"}</button></div>${open?watchRulerHtml(chapters,totalMs,"")+`<div class="watch-chapters">${chapters.map((c,i)=>{
    const len=(chapters[i+1]?chapters[i+1].start_ms:totalMs)-c.start_ms;
    return `<button type="button" class="watch-chapter" data-watch-chapter="${i}" data-start-ms="${c.start_ms}" title="${esc(c.title||`Chapter ${i+1}`)} · ${esc(clockFromSec(c.start_ms/1000))}${len>0?" · "+esc(fmtDur(len))+" long":""}"><span class="watch-chapter-art"><span class="watch-art-fallback">${String(i+1).padStart(2,"0")}</span><span class="watch-chapter-n">${String(i+1).padStart(2,"0")}</span><span class="watch-chapter-tc">${esc(clockFromSec(c.start_ms/1000))}</span><span class="watch-chapter-prog"><i></i></span></span><strong>${esc(c.title||`Chapter ${i+1}`)}</strong></button>`;
  }).join("")}</div>`:""}`;
  rail.querySelectorAll('[data-watch-chapter]').forEach(b=>b.addEventListener('click',()=>{if(WATCH===w&&w.accepted)seekTo(Number(b.dataset.startMs)/1000);}));
  rail.querySelectorAll('[data-watch-fold]').forEach(b=>b.addEventListener('click',()=>watchToggleFold(b.dataset.watchFold)));
  w.chapterMarked=-1;
  watchMarkChapter();
  if(open&&w.accepted)watchLoadThumbs(w,rail,file);
}
// Keep the two server extraction slots as the ceiling. Only retain images
// near the visible strip. On small-memory devices omit speculative reads.
const WATCH_THUMB_LANES=2;
function watchLoadThumbs(w,rail,file){
  const strip=rail.querySelector(".watch-chapters");
  const generation=AUTH_GENERATION;
  // The rail owns failure history. Visibility owns only the active work.
  const tiles=new Map(),pending=new Set(),jobs=new Map();
  const small=Reflect.get(navigator,"deviceMemory")<=2;
  let active=0;
  const current=()=>WATCH===w&&w.cancelThumbs===cancel&&generation===AUTH_GENERATION;
  function retire(art){
    const job=jobs.get(art);
    if(!job)return;
    jobs.delete(art);
    pending.delete(job);
    clearTimeout(job.retry);
    job.controller?.abort();
    job.image?.remove();
  }
  function cancel(){
    observer?.disconnect();
    for(const art of jobs.keys())retire(art);
    w.cancelThumbs=null;
  }
  function pump(){
    while(current()&&active<WATCH_THUMB_LANES&&pending.size){
      const job=pending.values().next().value;
      pending.delete(job);
      active++;
      void load(job).finally(()=>{active--;pump();});
    }
  }
  async function load(job){
    const {art,tile}=job;
    const live=()=>current()&&art.isConnected&&jobs.get(art)===job;
    if(!live())return;
    // A retry spends its slot on dispatch, even if the viewer then scrolls away.
    if(tile.retryAt)tile.exhausted=true;
    const controller=job.controller=new AbortController();
    // The server can spend 10 s waiting for a permit and 15 s extracting.
    const deadline=setTimeout(()=>controller.abort(),30000);
    let transient=true,objectUrl;
    try{
      // Video detail has no mtime. Revalidate even a fresh browser entry
      // against the server's file id, size, mtime and chapter ETag. Shared
      // uses a revision-bound locator and refuses extra query parameters.
      const response=await fetch(tile.url,{cache:"no-cache",signal:controller.signal,
        headers:TOKEN?{authorization:"Bearer "+TOKEN}:{},credentials:"omit",redirect:"error"});
      if(response.status!==200||response.headers.get("content-type")!=="image/jpeg"){
        transient=[202,408,429,500,502,503,504].includes(response.status);
        controller.abort();
      }else{
        const blob=await response.blob();
        if(!live())return;
        controller.signal.throwIfAborted();
        transient=false;
        objectUrl=URL.createObjectURL(blob);
        const img=new Image();
        img.alt="";
        controller.signal.addEventListener("abort",()=>img.removeAttribute("src"),{once:true});
        img.src=objectUrl;
        await img.decode();
        if(!live())return;
        controller.signal.throwIfAborted();
        tile.retryAt=0;
        tile.exhausted=false;
        job.image=img;
        art.prepend(img);
        return;
      }
    }catch{
      // A transport failure can recover. Malformed images keep the number.
    }finally{
      clearTimeout(deadline);
      if(objectUrl)URL.revokeObjectURL(objectUrl);
      job.controller=null;
    }
    if(!live())return;
    if(transient&&!tile.exhausted){
      tile.retryAt=performance.now()+4000;
      schedule(job,4000);
    }else{
      tile.exhausted=true;
      art.classList.add("watch-art-missing");
      observer?.unobserve(art);
      retire(art);
    }
  }
  function schedule(job,delay){
    if(delay<=0){pending.add(job);return;}
    job.retry=setTimeout(()=>{
      if(current()&&jobs.get(job.art)===job){pending.add(job);pump();}
    },Math.ceil(delay));
  }
  function enqueue(art){
    const tile=tiles.get(art);
    if(jobs.has(art)||tile.exhausted)return;
    const job={art,tile};
    jobs.set(art,job);
    schedule(job,tile.retryAt-performance.now());
  }
  const observer=typeof IntersectionObserver==="function"?new IntersectionObserver(entries=>{
    if(!current())return;
    for(const entry of entries){
      if(entry.isIntersecting)enqueue(entry.target);
      else retire(entry.target);
    }
    pump();
  },{root:strip,rootMargin:small?"0px":"0px 50%"}):null;
  w.cancelThumbs=cancel;
  strip.querySelectorAll(".watch-chapter-art").forEach((art,i)=>{
    tiles.set(art,{url:watchChapterThumbUrl(file,i),retryAt:0,exhausted:false});
    if(observer)observer.observe(art);else enqueue(art);
  });
  pump();
}
function watchMarkChapter(){
  if(!watchTitlePage())return;
  const position=WATCH.accepted?pbPosSec()*1000:0;
  const total=WATCH.accepted?pbTotalSec()*1000:0;
  if(total)document.querySelectorAll(".watch-remaining").forEach(r=>{r.textContent=fmtDur(Math.max(0,total-position))+" left";});
  if(!WATCH.page)return;
  const f=watchCurrentFile();
  if(f){const sig=`${watchSelectedAudio(f)}|${watchSelectedSub(f)}|${WATCH.accepted}|${PLAYER?.sessionId||""}|${PLAYER?.vod||false}|${PLAYER?.method||""}|${PLAYER?._mediaAttachmentOrdinal||0}`;if(sig!==WATCH.ledgerSig)watchRenderLedger();}
  const rail=document.getElementById("watch-rail");if(!rail||rail.hidden)return;
  const chapters=watchChapters();if(!chapters.length)return;
  const totalMs=(f&&f.duration_ms)||WATCH.page.runtime||total||0;
  let current=-1;
  chapters.forEach((c,i)=>{if(position>=c.start_ms)current=i;});
  const pos=document.getElementById("watch-chapter-pos");if(pos)pos.textContent=`${clockFromSec(position/1000)} / ${clockFromSec((total||totalMs)/1000)}`;
  const now=document.getElementById("watch-chapter-now");if(now)now.textContent=current>=0?(chapters[current].title||`Chapter ${current+1}`):"—";
  rail.querySelectorAll("[data-watch-playhead]").forEach(p=>{p.style.width=totalMs?`${(100*Math.min(1,Math.max(0,position/totalMs))).toFixed(2)}%`:"0%";});
  const buttons=rail.querySelectorAll('[data-watch-chapter]');
  buttons.forEach((b,i)=>{
    const start=Number(b.dataset.startMs),end=chapters[i+1]?chapters[i+1].start_ms:totalMs;
    if(i===current){b.setAttribute('aria-current','true');const prog=b.querySelector('.watch-chapter-prog i');if(prog)prog.style.width=end>start?`${(100*Math.min(1,Math.max(0,(position-start)/(end-start)))).toFixed(1)}%`:"0%";}
    else b.removeAttribute('aria-current');
  });
  if(current!==WATCH.chapterMarked){
    WATCH.chapterMarked=current;
    // Keep the current chapter in view along the strip only — never scroll the
    // page, which is what scrollIntoView would do while somebody is watching.
    const b=buttons[current],strip=b&&b.parentElement;
    if(b&&strip&&WATCH.accepted){
      const left=b.offsetLeft-strip.offsetLeft,right=left+b.offsetWidth;
      if(left<strip.scrollLeft||right>strip.scrollLeft+strip.clientWidth)strip.scrollTo({left:Math.max(0,left-10),behavior:"smooth"});
    }
  }
}

function watchAiCaptionLabel(){
  const local=typeof SUBTITLE_TRANSLATION!=="undefined"?SUBTITLE_TRANSLATION:null,shared=typeof SHARED_CAPTION_READER!=="undefined"?SHARED_CAPTION_READER:null;
  const state=local?.player===PLAYER?local:shared?.player===PLAYER?shared:null,task=state?.task||state?.asset?.task,language=state?.outputLanguage||state?.asset?.output_language||"";
  return `${language} · AI ${task==="transcribe"?"captions":"translation"}`;
}
function watchTranslationAction(file){
  if(!ME||!file?.available||!file.video_codec)return "";
  if(playbackFileContextForFile(file).source_ref.kind==="local")return "";
  return `<button type="button" class="ghost sm" data-watch-translate="${esc(String(file.id))}">Available AI captions</button>`;
}
function watchTextTranslationAction(file){
  return ME&&file?.available&&file.video_codec&&playbackFileContextForFile(file).source_ref.kind==="local"?`<button type="button" class="ghost sm" data-watch-text-translate="${esc(String(file.id))}">Translate existing subtitles</button>`:"";
}
async function watchOpenCaptionPanel(button,kind){
  const file=watchCurrentFile(),key=kind==="text"?"watchTextTranslate":"watchTranslate";
  if(!file||button.dataset[key]!==String(file.id))return;
  const owner=WATCH,dialog=button.closest("dialog");if(dialog?.open)dialog.close();
  if(WATCH.mode==="full"){
    if(document.fullscreenElement&&document.exitFullscreen){try{await document.exitFullscreen();}catch(error){return;}}
    else if(isFullscreenAnywhere()){exitFullscreenAnywhere();return;}
    if(WATCH!==owner||watchCurrentFile()!==file)return;watchReturnBrowser();
  }
  const shared=playbackFileContextForFile(file).source_ref.kind!=="local";
  const id=kind==="text"?"watch-subtitle-text-translation":shared?"watch-shared-captions":"watch-subtitle-translation",panel=document.getElementById(id);if(!panel)return;
  if(kind==="text")await openTextSubtitleTranslation(button);else if(shared)await openSharedCaptionReader(button);else await translationOpen(button);
  if(panel.isConnected){panel.focus({preventScroll:true});panel.scrollIntoView({block:"nearest"});}
}
function watchTranslateSubtitles(button){return watchOpenCaptionPanel(button,"speech");}
function watchTranslateTextSubtitles(button){return watchOpenCaptionPanel(button,"text");}
function openPlayerCaptionControls(kind){
  closeMenu();const file=watchCurrentFile();if(!file)return;
  const button={dataset:kind==="text"?{watchTextTranslate:String(file.id)}:{watchTranslate:String(file.id)},closest:()=>null};
  return watchOpenCaptionPanel(button,kind);
}
