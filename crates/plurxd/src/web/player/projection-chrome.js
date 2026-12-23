"use strict";
// ---- projection chrome, skip intro/credits --------------------------------
// Reveal the title bar / cursor on activity; hide them after a quiet spell
// while the video is actually playing (projection feel).
function playerActivity(){
  const p=document.getElementById("player"); if(!p) return;
  const wasIdle=p.classList.contains("idle");
  p.classList.remove("idle");
  if(wasIdle&&document.activeElement===document.body){
    const last=document.getElementById((PLAYER&&PLAYER._lastFocusedControl)||"pbplay")||document.getElementById("pbplay");
    if(last) last.focus({preventScroll:true});
  }
  clearTimeout(PLAYER.idleTimer);
  // The idle tick is an input like any other. Asking the routing table which
  // states may hide keeps one answer in one place: the hand-written
  // suppression list that used to live here had already drifted from the
  // contract (it did not know about a pointer scrub).
  PLAYER.idleTimer=setTimeout(function idle(){
    const v=document.getElementById("video");
    const outcome=(v&&!v.paused&&!v.ended)
      ? watchRouteInput(playerInputState(),"idle")
      : "ignore";
    if(outcome==="ignore"){ PLAYER.idleTimer=setTimeout(idle,4000); return; }
    applyPlayerOutcome(outcome,{direction:"idle"});
  },4000);
}
// Web input stays desktop at every width and pointer capability.
function playerInputSurface(){ return "desktop"; }
// One pending position, however it was started: arrows and J/L set
// `_seekPending`, a pointer drag sets `_seekPreview`. Either one means the
// bar is showing a time the film is not at yet.
function playerSeekPending(){ return !!(PLAYER&&(PLAYER._seekPending!=null||PLAYER._seekPreview!=null)); }
// The HDR10+ attribute of the exact session's sent-stream description, bound
// as the Picture panel binds it (session, playing rendition, a planned or
// sampled reading), or null when it describes something else or no answer.
function playbackQualitySentHdr10Plus(p){
  const sent=p?.health?.sent_stream,session=sent?.session;
  if(!p?.sessionId||p.health?.id!==p.sessionId||!session||session.kind!=="hls"||session.id!==p.sessionId) return null;
  const rendition=typeof playbackInfoPlayingRendition==="function"?playbackInfoPlayingRendition(p):null;
  if(rendition!=null&&sent.rendition!=null&&sent.rendition!==rendition) return null;
  const leaf=sent.video?.hdr10plus;
  if(!leaf||(leaf.basis!=="planned"&&leaf.basis!=="sampled")) return null;
  return ["copied","carried","generated","not_carried"].includes(leaf.value)?leaf.value:null;
}
function updatePlaybackQualityChrome(v,p){
  if(!v||!p||PLAYER!==p||document.getElementById("video")!==v) return;
  const now=performance.now(),presentation=p.transportPresentation;
  let current=p.qualityChrome;
  const width=Math.round(Number(v.videoWidth)||0),height=Math.round(Number(v.videoHeight)||0);
  const owns=playbackOwnsAttachedMedia(p)&&!p.terminalStop;
  if(owns&&!p.preparedCommitting&&!v.seeking&&width>0&&height>0
    &&presentation?.element===v&&presentation.attachment===p.mediaAttachment
    &&Number.isFinite(p.presentationAdvancedAt)&&current?.proof!==p.presentationAdvancedAt){
    // Intrinsic dimensions belong to the presented picture. The menu and
    // source metadata can describe another stream during a pending change.
    const label=playbackQualityResolution(width,height)||`${width}×${height}`;
    const reported=statsStreamFormat(p)?.dynamic_range;
    const attachedRange=reported||p.mediaAttachment?.qualityRange;
    const grade=["sdr","hdr10","hdr10plus","hlg","dolby_vision"].includes(attachedRange)?attachedRange:null;
    // HDR10+ is an attribute of the grade, read from the evidence the grade
    // came from: the exact session's sent-stream description beside its
    // stream report, else what this attachment's own response said.
    const hdr10plus=reported?playbackQualitySentHdr10Plus(p):p.mediaAttachment?.qualityHdr10Plus;
    const candidate=(p.qualityCandidates||[]).find(row=>row.id===p.qualityCandidateId);
    const codec=["h264","hevc","av1","vp9","vp8"].includes(candidate?.planned_codec)?candidate.planned_codec:null;
    // A new raster is a quality change even inside one tier (the 1608 and
    // 1440 rungs of a scope title are both wide); the label names it when it
    // can, the raster when both sides share a label.
    const resized=!!current&&(current.width!==width||current.height!==height);
    const rangeChanged=!!current&&current.grade&&grade&&current.grade!==grade;
    const codecChanged=!!current&&current.codec&&codec&&current.codec!==codec;
    const changed=resized||rangeChanged||codecChanged;
    // The grade alone decides a range change; the label names HDR10+ when
    // the dynamic metadata rides on an HDR10 picture.
    const labelRange=grade&&typeof hdr10PlusLabelRange==="function"?hdr10PlusLabelRange(grade,hdr10plus):grade;
    const range=labelRange?({dolby_vision:"Dolby Vision",hdr10plus:"HDR10+"}[labelRange]||labelRange.toUpperCase()):"";
    const transition=!resized?label:current.label!==label?`${current.label} → ${label}`
      :`${current.width}×${current.height} → ${width}×${height}`;
    const noticeRange=(rangeChanged||(!resized&&range!=="SDR"))?range:"";
    const noticeCodec=!resized&&codec?codec.toUpperCase():"";
    const notice=[transition,noticeRange,noticeCodec].filter(Boolean).join(" · ");
    const rangeEvidenceLost=!!current?.grade&&!grade;
    current=p.qualityChrome={width,height,label,grade,range,codec,proof:p.presentationAdvancedAt,
      notice:changed?`Quality changed: ${notice}`:rangeEvidenceLost?"":current?.notice||"",
      until:changed?now+3500:rangeEvidenceLost?0:current?.until||0};
  }
  const selected=playQuality();
  const mode=selected==="auto"?"Auto":["original","nomse"].includes(selected)?"Original":"Manual";
  const modeNode=document.getElementById("pbqualitymode"),resolution=document.getElementById("pbqualitycurrent");
  if(modeNode) modeNode.textContent=mode;
  if(resolution) resolution.textContent=current?.label||"—";
  const button=document.getElementById("pbquality");
  if(button){
    const detail=current?`${mode} · ${current.label} (${current.width}×${current.height})${current.range?` · ${current.range}`:""}`:`${mode} · awaiting picture`;
    button.title=`Playback quality: ${detail}`;
    button.setAttribute("aria-label",`Playback quality: ${detail}`);
  }
  const notice=document.getElementById("pqualitynotice");
  if(!notice) return;
  const surface=PLAYBACK_SURFACE.surface;
  const clear=owns&&!p.preparedCommitting&&!p.controlSeek&&(!surface||surface.kind==="none");
  if(current&&!clear) current.until=0;
  const shown=clear&&current?.until>now;
  notice.hidden=!shown;
  const message=shown?current.notice:"";
  if(notice.textContent!==message) notice.textContent=message;
}
function playerInputState(){
  const p=document.getElementById("player");
  // The input contract's `failed` state is the presenter's answer, not a DOM
  // class four call sites could set: a BLOCKING surface whose class is a
  // prompt or a terminal — one with an answer the viewer has to give. A
  // full-screen `preparing` covers the picture and asks nothing, so it keeps
  // today's routing (PLAYBACK-SURFACE-CONTRACT.md §4).
  // The model, not `PLAYER.surfaceState`: they are the same object whenever
  // there is a player, and when there is not — a cold start whose create was
  // refused before `play()` built one — the prompt on screen still has to
  // route as `failed` rather than as ordinary transport.
  if(PlaybackPolicy.surfaceEntersFailedRouting(PLAYBACK_SURFACE.surface)) return "failed";
  // Contract §2.2 orders the precedence scrub → menu → info: a pending seek
  // is the most local thing on screen, so Escape cancels it rather than
  // closing whatever is behind it.
  const seek=document.getElementById("pseek");
  const onSeek=document.activeElement===seek||!!(PLAYER&&PLAYER._seekDragging);
  if(onSeek&&playerSeekPending()) return "scrub";
  const menu=document.getElementById("pmenu");
  if(menu&&menu.classList.contains("on")) return "menu";
  // `info` is focus inside the panel (contract §1). A sheet covers the
  // controls and is modal; the docked panel is not, so with focus on the
  // transport beside it the arrows seek as they would without it.
  const so=document.getElementById("statsov");
  if(so&&so.classList.contains("on")&&(so.getAttribute("aria-modal")==="true"||so.contains(document.activeElement))) return "info";
  if(onSeek) return "timeline";
  if(p&&p.classList.contains("idle")) return "hidden";
  return "transport";
}
// What an open docked panel still owns while focus is outside it: Back
// closes playback info before it leaves the player (§2.2, scrub → menu →
// info), and the chrome does not hide beside it (hide_after_ms). Null when
// the routing table answers alone.
function playerPanelOutcome(state,input){
  const so=document.getElementById("statsov");
  if(!so||!so.classList.contains("on")||!["hidden","transport","timeline"].includes(state)) return null;
  if(input==="back") return "close_info";
  if(input==="idle") return "ignore";
  return null;
}
// ---- title info panel -----------------------------------------------------
// What you're watching, sat above the transport: title (series + SxEyy for an
// episode), release year or air date, runtime, and the synopsis. It rides the
// same auto-hide as the rest of the chrome, so it's there when you reach for the
// controls and gone while you're actually watching. Toggle with the ⓘ button;
// the choice sticks per browser.
function playerInfoOn(){ try{ return localStorage.getItem("plurx_playerinfo")!=="0"; }catch(e){ return true; } }
function togglePlayerInfo(){
  if(WATCH&&WATCH.mode!=="full"){watchShowTitleInfo();return;}
  const on=!playerInfoOn();
  try{ localStorage.setItem("plurx_playerinfo", on?"1":"0"); }catch(e){}
  renderPlayerInfo(); playerActivity();
  toast(on?"Title info shown":"Title info hidden");
}
function renderPlayerInfo(){
  if(typeof watchRefreshFactBadges==="function")watchRefreshFactBadges();
  const c=document.getElementById("pinfo"); if(!c) return;
  const b=document.getElementById("pbinfo"); if(b) b.classList.toggle("on", playerInfoOn());
  const m=(PLAYER&&PLAYER.meta)||null;
  if((WATCH&&WATCH.mode!=="full")||!m || !playerInfoOn()){ c.innerHTML=""; return; }
  // An episode reads "Show · S02E05 · Episode title"; a movie is just its title.
  const se=(m.season!=null&&m.episode!=null)
    ? `S${String(m.season).padStart(2,"0")}E${String(m.episode).padStart(2,"0")}` : "";
  const head=[m.show?esc(m.show):"", se, esc(m.title||"")].filter(Boolean);
  const bits=[];
  // Episodes are placed by air date; a movie by its release year.
  if(m.air_date) bits.push(esc(fmtDate(m.air_date)));
  else if(m.year) bits.push(String(m.year));
  if(m.runtime_ms) bits.push(fmtDur(m.runtime_ms));
  const facts=playerFactBadges();
  c.innerHTML=`<h3>${head.join(' <i>·</i> ')}</h3>`
    +(facts?`<div class="vbadges pifacts">${facts}</div>`:``)
    +(bits.length?`<div class="pimeta">${bits.join(' <i>·</i> ')}</div>`:``)
    +(m.overview?`<p>${esc(m.overview)}</p>`:``)
    +(PLAYER&&PLAYER.libraryChannel?`<div class="lc-actions"><button onclick="libraryChannelWatchFromStart()">Watch from start</button><span class="pill">FOLLOWING</span></div>`:``)
    +(WATCH?.page?watchTranslationAction(watchCurrentFile()):"")
    +(m.return_channel_id?`<div class="lc-actions"><button onclick="returnToLibraryChannel()">Return to channel</button></div>`:``);
  c.querySelector("[data-watch-translate]")?.addEventListener("click",event=>watchTranslateSubtitles(event.currentTarget));
}
// Build the panel's payload from an item (plus its ancestors, so an episode can
// name its show). Kept next to the renderer so the two stay in step.
function playerMeta(it, ancestors){
  if(!it) return null;
  const show=(ancestors||[]).find(a=>a.kind==='show');
  return { item_id:it.id, title:it.title||"", overview:it.overview||"", year:it.year||null,
    air_date:it.air_date||null, runtime_ms:it.runtime_ms||0, kind:it.kind||"",
    show:(it.kind==='episode'&&show)?show.title:(it.show_title||null),
    season:(it.season_number!=null)?it.season_number:null,
    episode:(it.episode_number!=null)?it.episode_number:null };
}
