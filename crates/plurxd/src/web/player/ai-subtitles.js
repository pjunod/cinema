"use strict";

let AI_CAPTION_PLAYBACK=null;
const AI_CAPTION_OPTIONS=new WeakMap();
const AI_CAPTION_ITEM=new WeakMap();
const AI_CAPTION_PLAYER_FILES=new WeakMap();

function aiCaptionPath(file,query={}){return playbackFileApiPath(playbackFileContextForFile(file),"ai-subtitles",query);}
function aiCaptionOperationPath(id){return `/ai-subtitles/operations/${encodeURIComponent(id)}`;}
function aiCaptionLocal(file){return !!file?.available&&!!file.video_codec&&playbackFileContextForFile(file).source_ref.kind==="local";}
function aiCaptionActive(operation){return operation?.state==="queued"||operation?.state==="working";}
function aiCaptionTerminalError(error){
  return [401,403,404].includes(error.status)||(error.status===409&&error.code==="source_changed");
}

function aiCaptionPlayerFile(){
  const player=PLAYER;
  if(!player?.fileId||player.libraryChannel||playbackFileContextForPlayer(player).source_ref.kind!=="local")return null;
  const detail=typeof watchCurrentFile==="function"?watchCurrentFile():null;
  if(detail&&String(detail.id)===String(player.fileId))return detail;
  const cached=AI_CAPTION_PLAYER_FILES.get(player);
  if(cached)return cached;
  const file={
    id:player.fileId,fileContext:playbackFileContextForPlayer(player),
    available:true,video_codec:player.source?.video_codec,duration_ms:player.durMs||player.knownDur
  };
  AI_CAPTION_PLAYER_FILES.set(player,file);
  return file;
}

function aiCaptionReadOptions(file,audio=null,target="en"){
  if(!aiCaptionLocal(file))return Promise.resolve(null);
  const auth=AUTH_GENERATION;
  const cached=AI_CAPTION_OPTIONS.get(file);
  if(cached?.auth===auth&&cached.audio===audio&&cached.target===target&&Date.now()-cached.at<15000)return cached.request;
  const request=api(aiCaptionPath(file,audio==null?{target}:{target,audio_index:audio})).catch(error=>{
    if(AI_CAPTION_OPTIONS.get(file)?.request===request)AI_CAPTION_OPTIONS.delete(file);
    throw error;
  });
  AI_CAPTION_OPTIONS.set(file,{auth,audio,target,request,at:Date.now(),options:null});
  request.then(options=>{
    const entry=AI_CAPTION_OPTIONS.get(file);
    if(entry?.request===request&&auth===AUTH_GENERATION)entry.options=options;
  },()=>{});
  return request;
}

function aiCaptionMenu(file){
  if(!aiCaptionLocal(file)||!playbackCaptionAttachment(PLAYER))return "";
  const timing=AI_CAPTION_PLAYBACK?.player===PLAYER?"":externalTimingMenu(PLAYER);
  return timing+aiCaptionChoices(file);
}

function aiCaptionChoices(file){
  if(!aiCaptionLocal(file)||!playbackCaptionAttachment(PLAYER))return "";
  const current=AI_CAPTION_PLAYBACK;
  if(current?.player===PLAYER){
    const alternatives=current.operation?.route==="text"
      ? `<button type="button" onclick="aiCaptionStartPlayback('audio')">Use the audio instead</button>`
      : '<button type="button" onclick="aiCaptionLanguageOptions()">Wrong language?</button>';
    return `<button class="sel" type="button" onclick="aiCaptionStopPlayback()">AI subtitles · ${esc(current.status)}<small>Stop</small></button>
      ${alternatives}<div id="ai-language-options"></div>
      <div class="amsec">Timing</div><button type="button" onclick="aiCaptionShift(-250)">Earlier by 250 ms</button>
      <button type="button" onclick="aiCaptionShift(250)">Later by 250 ms</button>`;
  }
  const audio=translationAttachedAudioOrdinal(PLAYER);
  const entry=AI_CAPTION_OPTIONS.get(file),options=entry?.auth===AUTH_GENERATION&&entry.audio===audio&&entry.target==="en"?entry.options:null;
  if(!options){
    const owner=PLAYER;
    void aiCaptionReadOptions(file,audio).then(()=>{
      const mount=document.getElementById("ai-caption-menu");
      if(PLAYER===owner&&mount&&aiCaptionPlayerFile()===file){
        mount.innerHTML=aiCaptionChoices(file);
        mount.querySelector("button")?.setAttribute("role","menuitem");
      }
    },()=>{});
    return '<div id="ai-caption-menu"></div>';
  }
  if(!options.allowed||options.existing_index!=null||!options.route)return "";
  return `<button type="button" onclick="aiCaptionStartPlayback()">AI subtitles<small>${esc(options.label||"Create English subtitles")}</small></button>`;
}

function aiCaptionOwnsSession(session){
  return AI_CAPTION_PLAYBACK===session&&AUTH_GENERATION===session.auth;
}
function aiCaptionPlaybackCurrent(session){
  const player=session.player;
  return aiCaptionOwnsSession(session)&&!session.rebinding&&translationOwnsPlayer(session)&&
    playbackCaptionAttachment(player)===session.attachment&&player.captionIntentSerial===session.serial&&
    document.getElementById("video")===session.video;
}
function aiCaptionPosition(session){
  return Math.max(0,Math.min(14399999,Math.floor(positionForPlaybackIntent(session.video,session.player)*1000)));
}
function aiCaptionRelease(session,id){
  if(id&&session.auth===AUTH_GENERATION){
    const path=aiCaptionOperationPath(id);
    void api(`${path}/viewer?playback_id=${encodeURIComponent(session.playbackId)}`,{method:"DELETE",keepalive:session.releaseOnPageHide===true}).catch(()=>{});
  }
}
function aiCaptionCoverage(session,result){
  const bar=document.getElementById("ptimeline");
  if(!bar)return;
  const duration=session.duration||Number(session.player.durMs)||0;
  const ready=Number(result?.ready_to_ms)||0;
  const begin=Number(result?.ready_from_ms)||0;
  if(duration>0&&ready>begin){
    bar.style.setProperty("--ai-caption-progress",Math.min(100,ready/duration*100)+"%");
    bar.style.setProperty("--ai-caption-start",Math.max(0,Math.min(100,begin/duration*100))+"%");
  }else{
    bar.style.removeProperty("--ai-caption-progress");
    bar.style.removeProperty("--ai-caption-start");
  }
}
function aiCaptionRetirePlayback(pageHide=false){
  const session=AI_CAPTION_PLAYBACK;
  if(!session)return;
  AI_CAPTION_PLAYBACK=null;
  session.releaseOnPageHide=pageHide;
  clearTimeout(session.timer);
  session.controller.abort();
  session.video.removeEventListener("seeked",session.seek);
  if(session.track)session.track.mode="disabled";
  aiCaptionCoverage(session,null);
  if(session.operation?.route!=="download")aiCaptionRelease(session,session.operation?.id);
  pbSyncSubIcon();
}
function aiCaptionAttachmentWillChange(player){
  const session=AI_CAPTION_PLAYBACK;
  if(!session)return;
  if(String(player?.fileId)!==String(session.file.id)||
     playbackFileContextForPlayer(player).source_ref.kind!=="local"||
     translationAudioOrdinal(player)!==session.audioIndex){
    aiCaptionRetirePlayback();
    return;
  }
  session.rebinding=true;
  aiCaptionInvalidateWindow(session);
}
function aiCaptionInvalidateWindow(session){
  session.window++;
  session.controller.abort();
  session.controller=new AbortController();
  clearTimeout(session.timer);
  if(session.track)session.track.mode="disabled";
}
function aiCaptionBindVideo(session,video){
  if(video===session.video)return;
  session.video.removeEventListener("seeked",session.seek);
  session.video=video;
  video.addEventListener("seeked",session.seek);
  session.track=null;
}
function aiCaptionAttachmentDidBegin(player,token){
  const session=AI_CAPTION_PLAYBACK;
  if(!session?.rebinding||String(player.fileId)!==String(session.file.id))return;
  const video=document.getElementById("video");
  if(!video)return;
  aiCaptionBindVideo(session,video);
  session.player=player;
  session.attachment=token;
  session.serial=player.captionIntentSerial;
}
function aiCaptionAttachmentPositionReady(player,token){
  const session=AI_CAPTION_PLAYBACK;
  if(!session?.rebinding||session.player!==player||session.attachment!==token||!token?.captionPositionReady)return;
  session.rebinding=false;
  session.heartbeat=0;
  void aiCaptionPoll(session);
}
// Prepared exposure and rollback have an aligned clock and retain the attachment.
// Source-time cues can be projected onto either element while its new window loads.
function aiCaptionAdoptMediaElement(player,video){
  const session=AI_CAPTION_PLAYBACK;
  if(!session||!aiCaptionOwnsSession(session)||PLAYER!==player||session.player!==player||
     session.attachment!==playbackCaptionAttachment(player)||session.serial!==player.captionIntentSerial||
     video===session.video||document.getElementById("video")!==video)return;
  aiCaptionInvalidateWindow(session);
  aiCaptionBindVideo(session,video);
  session.rebinding=false;
  session.heartbeat=0;
  if(session.cues?.length)aiCaptionPaint(session,session.cues);
  void aiCaptionPoll(session);
}

function aiCaptionStopPlayback(){
  aiCaptionRetirePlayback();
  closeMenu();
}

async function aiCaptionStartPlayback(route="auto",spokenLanguage=null){
  const player=PLAYER,file=aiCaptionPlayerFile();
  const attachment=playbackCaptionAttachment(player);
  if(!attachment||!aiCaptionLocal(file)||player.pendingMediaChange||typeof play==="function"&&play.pendingIntent)return;
  closeMenu();
  const auth=AUTH_GENERATION,removingBurn=player.burnedSub!=null;
  const deselect=setSub(-1),serial=player.captionIntentSerial;
  if(removingBurn){
    // Off starts a full open for new frames. Only its successful attachment
    // may start the request. A refused or superseded open drops the callback.
    const open=play.pendingIntent;
    if(open?.predecessor===player)open.afterSubtitleBurnRemoval=next=>{
      if(next.mediaAttachment&&next.burnedSub==null&&next.curSub===-1)
        void aiCaptionStartOnAttachment(next,file,next.mediaAttachment,next.captionIntentSerial,auth,route,spokenLanguage);
    };
    await deselect;
    return;
  }
  await deselect;
  return aiCaptionStartOnAttachment(player,file,attachment,serial,auth,route,spokenLanguage);
}
async function aiCaptionStartOnAttachment(player,file,attachment,serial,auth,route,spokenLanguage){
  const video=document.getElementById("video");
  if(!video||PLAYER!==player||playbackCaptionAttachment(player)!==attachment||player.captionIntentSerial!==serial||AUTH_GENERATION!==auth)return;
  const session={
    player,video,attachment,auth,file,serial,
    audioIndex:translationAttachedAudioOrdinal(player),
    playbackId:translationUuid(),controller:new AbortController(),status:"Starting…",
    duration:Number(file.duration_ms)||0,window:0,timer:null,track:null,operation:null,heartbeat:0,delayMs:0
  };
  session.seek=event=>{
    if(event.currentTarget!==session.video||!aiCaptionPlaybackCurrent(session))return;
    aiCaptionInvalidateWindow(session);
    session.heartbeat=0;
    session.cues=[];
    void aiCaptionPoll(session);
  };
  AI_CAPTION_PLAYBACK=session;
  video.addEventListener("seeked",session.seek);
  pbSyncSubIcon();
  try{
    const request_id=translationUuid();
    const body={
      request_id,target:"en",route,playback_id:session.playbackId,
      position_ms:aiCaptionPosition(session),audio_index:session.audioIndex,
      spoken_language:spokenLanguage
    };
    // The start may have committed if the viewer switches tracks during the
    // request. Keep its receipt long enough to release that viewer.
    const operation=await api(aiCaptionPath(file),{method:"POST",body});
    if(!aiCaptionOwnsSession(session)){if(operation.route!=="download")aiCaptionRelease(session,operation.id);return;}
    session.operation=operation;
    void aiCaptionPoll(session);
  }catch(error){
    if(aiCaptionOwnsSession(session)){aiCaptionRetirePlayback();toast(error.message);}
  }
}

function aiCaptionShift(delta){
  const session=AI_CAPTION_PLAYBACK;
  if(!session||!aiCaptionPlaybackCurrent(session))return;
  session.delayMs=Math.max(-15000,Math.min(15000,session.delayMs+delta));
  aiCaptionPaint(session,session.cues||[]);
  toast(`Subtitle timing ${session.delayMs>0?"+":""}${session.delayMs} ms`);
}
function aiCaptionLanguageOptions(){
  const mount=document.getElementById("ai-language-options");
  if(!mount)return;
  const select=document.createElement("select");
  select.setAttribute("aria-label","Spoken language");
  for(const [language,label] of LANG_CHOICES)select.add(new Option(label,language));
  const go=document.createElement("button");
  go.type="button";go.textContent="Use this spoken language";
  go.addEventListener("click",()=>void aiCaptionStartPlayback("audio",select.value));
  mount.replaceChildren(select,go);
  select.focus();
}
function aiCaptionPaint(session,cues){
  session.cues=cues;
  const Cue=window.VTTCue||window.TextTrackCue;
  if(!Cue)return;
  if(!session.track){
    session.track=session.video._aiCaptionTrack||
      (session.video._aiCaptionTrack=session.video.addTextTrack("subtitles","English · AI","en"));
  }
  const track=session.track,wanted=new Map(),offset=(session.player.offset||0)-session.delayMs/1000;
  for(const cue of cues||[]){
    const start=Math.max(0,cue.start_ms/1000-offset),end=cue.end_ms/1000-offset;
    if(Number.isFinite(start)&&Number.isFinite(end)&&end>start&&typeof cue.text==="string"){
      wanted.set(JSON.stringify([start,end,cue.text]),{start,end,text:translationLiteral(cue.text)});
    }
  }
  if(track.mode==="disabled")track.mode="hidden";
  for(const cue of Array.from(track.cues||[])){
    if(wanted.has(cue.id))wanted.delete(cue.id);
    else track.removeCue(cue);
  }
  for(const [id,cue] of wanted){
    const rendered=new Cue(cue.start,cue.end,cue.text);
    rendered.id=id;
    track.addCue(rendered);
  }
  track.mode="showing";
}

async function aiCaptionPoll(session){
  if(session.polling){session.pollAgain=true;return;}
  if(!aiCaptionPlaybackCurrent(session)||!session.operation?.id)return;
  session.polling=true;
  try{await aiCaptionPollWindow(session);}
  finally{
    session.polling=false;
    if(session.pollAgain&&aiCaptionPlaybackCurrent(session)){
      session.pollAgain=false;
      void aiCaptionPoll(session);
    }
  }
}
// A viewer still waiting for a caption here is asked for every second, so a
// finished cue is not held back by the poll. Once captions cover the playhead
// the window already reaches ahead of it, and the usual pace is enough.
function aiCaptionCovers(result,position){
  return (result.ready_from_ms??0)<=position&&result.ready_to_ms>position;
}
function aiCaptionPollDelay(result,position){
  return result&&aiCaptionActive(result)&&!aiCaptionCovers(result,position)?1000:2500;
}
async function aiCaptionPollWindow(session){
  clearTimeout(session.timer);
  const windowId=++session.window;
  const current=()=>aiCaptionPlaybackCurrent(session)&&windowId===session.window;
  // A handoff writes the active player's selection and fetches its sidecar.
  // Keep reading and renewing the displayed decoder while an open is pending.
  const canSelect=()=>current()&&PLAYER===session.player&&!(typeof play==="function"&&play.pendingIntent);
  const pos=aiCaptionPosition(session),path=aiCaptionOperationPath(session.operation.id);
  const download=session.operation.route==="download";
  let delay=2500;
  try{
    if(!download&&Date.now()>=session.heartbeat&&(aiCaptionActive(session.operation)||session.operation.state==="complete")){
      const operation=await api(path+"/viewer",{method:"PUT",signal:session.controller.signal,body:{
        playback_id:session.playbackId,position_ms:pos,
        playback_rate:Math.max(0.25,Math.min(4,session.video.playbackRate||1))
      }});
      if(!current())return;
      session.operation=operation;
      session.heartbeat=Date.now()+10000;
    }
    const query=new URLSearchParams({from_ms:String(Math.max(0,pos-10000)),to_ms:String(Math.min(14400000,pos+35000))});
    const result=await api(download?path:path+`/cues?${query}`,{signal:session.controller.signal});
    if(!current())return;
    if(result.state==="failed"||result.state==="stopped"){
      aiCaptionRetirePlayback();
      toast(result.state==="failed"?"AI subtitles could not finish.":"AI subtitles stopped.");
      return;
    }
    const saved=result.state==="complete"&&(result.track_id||download&&result.track_index!=null);
    if(!download&&(!saved||result.cues?.length)){
      session.status=aiCaptionCovers(result,pos)?"Working":"Preparing…";
      delay=aiCaptionPollDelay(result,pos);
      aiCaptionCoverage(session,result);
      aiCaptionPaint(session,result.cues);
    }
    if(saved&&canSelect()){
      if(await aiCaptionUseStored(session,result,canSelect))return;
      if(current())session.status="Reconnecting…";
    }
  }catch(error){
    if(!current())return;
    if(aiCaptionTerminalError(error)){
      aiCaptionRetirePlayback();
      return;
    }
    session.status="Reconnecting…";
  }
  if(current())session.timer=setTimeout(()=>void aiCaptionPoll(session),delay);
}

async function aiCaptionUseStored(session,result,current){
  const player=session.player,catalog=player.subs,video=session.video,parent=session.controller.signal;
  const child=new AbortController(),signal=child.signal;
  const acquire=async()=>{
    const decision=await askDecision(session.file.id,"auto",{...player.preplay,subtitle:-1},signal,player);
    if(signal.aborted||!current())return null;
    const track=decision.subtitles?.find(track=>result.track_id
      ? track.downloaded_subtitle_id===result.track_id
      : result.route==="download"&&track.index===result.track_index&&!track.downloaded_subtitle_id);
    if(!track)return null;
    const response=await fetch(subUrl(track.index,track),{signal});
    if(signal.aborted||!current())return null;
    if(!response.ok){
      // A live producer can still serve cues while its new sidecar propagates.
      if(response.status===401||response.status===403||response.status===404&&result.route==="download")
        throw Object.assign(Error("The saved subtitle is unavailable."),{status:response.status});
      return null;
    }
    return {decision,track,text:await response.text()};
  };
  // The live viewer has a 15-second lease and heartbeats every 10 seconds.
  // Allow one short attempt per poll, including the decision and response body.
  let cancel;
  const cancelled=new Promise(resolve=>{cancel=()=>{child.abort();resolve(null);};});
  const deadline=setTimeout(cancel,2000);
  parent.addEventListener("abort",cancel,{once:true});
  let acquired;
  try{
    if(parent.aborted)return false;
    acquired=await Promise.race([acquire(),cancelled]);
  }finally{
    clearTimeout(deadline);
    parent.removeEventListener("abort",cancel);
  }
  if(!acquired||signal.aborted||!current()||catalog!==player.subs)return false;
  const {decision,track,text}=acquired;
  if(!/^\uFEFF?WEBVTT(?:[ \t][^\r\n]*)?(?:\r?\n|$)/.test(text))return false;
  const off=player.offset||0;
  // The server applied the track's saved timing to this VTT. The viewer's
  // live adjustment belongs to this playback and adds to that same timeline.
  const delayMs=result.track_id?(session.delayMs||0):0;
  if(!renderPlaybackVtt(video,text,off-delayMs/1000))return false;
  // The current element has accepted the whole saved track, including valid
  // empty WebVTT. Only now retire the live track and its viewer receipt.
  player.subs=decision.subtitles;
  player.curSub=track.index;
  player._subOff=off;
  translationSelectSource(player,track.index);
  rememberPlaybackSelection("subtitle",track.index);
  if(delayMs){
    player.preplay.subtitleTiming={auth:session.auth,fileId:session.file.id,trackId:result.track_id,delayMs};
  }
  aiCaptionRetirePlayback();
  notifyPlaybackControl();
  return true;
}

function aiCaptionItemMarkup(file){
  if(!aiCaptionLocal(file))return "";
  const preferred=file.playback_defaults?.subtitle?.preferred_language||"en";
  const preferredName=langName(preferred)||"English";
  const showAdd=!(file.subtitle_streams||[]).some(track=>langName(track.language)===preferredName&&!track.forced);
  const stored=(file.subtitle_streams||[]).filter(track=>track.ai&&track.track_id);
  return `<span class="ai-caption-item" data-ai-caption-file="${esc(String(file.id))}">
    ${showAdd?`<button type="button" class="ghost sm" data-ai-caption-open>+ ${esc(preferredName)}</button>`:""}
    ${stored.map(track=>`<button type="button" class="ghost sm" data-ai-caption-track="${track.index}" aria-label="Manage English AI subtitle">English · AI ⋯</button>`).join("")}
    <span data-ai-caption-actions></span><span data-ai-caption-status role="status"></span></span>`;
}
async function aiCaptionSearch(file,panel,language,refreshTracks){
  panel.textContent="Searching OpenSubtitles…";
  try{
    const data=await api(playbackFileApiPath(playbackFileContextForFile(file),"subtitles/search",{language}));
    if(!panel.isConnected)return;
    panel.replaceChildren();
    for(const match of (data.results||[]).slice(0,20)){
      const button=document.createElement("button");
      button.type="button";button.className="ghost sm";button.textContent=match.release||"Subtitle match";
      button.addEventListener("click",()=>void downloadSubtitle(file.id,match.file_id,match.language,button,refreshTracks));
      panel.appendChild(button);
    }
    if(!panel.childElementCount)panel.textContent="No subtitle matches found.";
  }catch(error){if(panel.isConnected)panel.textContent=error.message;}
}

function aiCaptionBindPreplay(node,page){
  for(const host of node.querySelectorAll("[data-ai-caption-preplay]")){
    const file=page.files.find(row=>String(row.id)===host.dataset.aiCaptionPreplay);
    aiCaptionBindItem(host,file,page);
  }
}

async function aiCaptionRefreshPlayerTracks(player,file,current){
  if(!player?.started||!current()||!samePlaybackFile(player,playbackFileContextForFile(file)))return;
  const catalog=player.subs;
  // The old selected index may already have disappeared. This read only needs
  // the decision's track identities and delivery capabilities.
  const decision=await askDecision(playbackFileContextForFile(file),"auto",{...player.preplay,subtitle:-1},null,player);
  if(!current()||!player.started||player.subs!==catalog||!Array.isArray(decision.subtitles))return;
  const selected=catalog?.find(track=>track.index===player.curSub);
  const id=selected?.downloaded_subtitle_id||selected?.track_id;
  player.subs=decision.subtitles;
  if(!id)return;
  const moved=player.subs.find(track=>track.downloaded_subtitle_id===id);
  if(!moved){await setSub(-1);return;}
  if(moved.index===player.curSub)return;
  player.curSub=moved.index;
  if(player.captionIntent?.kind==="source")player.captionIntent={kind:"source",index:moved.index};
  rememberPlaybackSelection("subtitle",moved.index);
  const video=/** @type {HTMLVideoElement|null} */(document.getElementById("video"));
  if(video&&!Array.from(video.textTracks||[]).some(track=>track.mode==="showing"))
    await attachPlaybackSubtitle(video,player,moved.index);
}

function aiCaptionRefreshPreplay(file,before,after,removedIndex){
  const key=playbackFileKey(playbackFileContextForFile(file)),selection=PREPLAY[key];
  if(selection?.subtitle==null||selection.subtitle<0)return;
  const previous=before.find(track=>track.index===selection.subtitle);
  const id=selection.subtitleTrackId||previous?.track_id;
  // Older catalogs omitted provider IDs. A deletion shifts every later
  // stored ordinal, so an unidentified choice there can no longer be proved.
  if(!id&&(!Number.isInteger(removedIndex)||selection.subtitle<removedIndex))return;
  const matches=id?after.filter(track=>track.track_id===id):[];
  const index=matches.length===1?matches[0].index:-1;
  if(index===selection.subtitle&&selection.subtitleTrackId===id)return;
  const next={...selection,subtitle:index};
  if(index>=0)next.subtitleTrackId=id;
  else delete next.subtitleTrackId;
  PREPLAY[key]=next;
}

function aiCaptionBindItem(node,file,preplay=null){
  if(!aiCaptionLocal(file))return;
  const mount=node.querySelector("[data-ai-caption-file]");
  if(!mount||mount._aiCaptionBound)return;
  mount._aiCaptionBound=true;
  const panel=mount.querySelector("[data-ai-caption-actions]");
  const status=mount.querySelector("[data-ai-caption-status]");
  const owner=WATCH,auth=AUTH_GENERATION;
  const ownsFile=()=>auth===AUTH_GENERATION&&owner===WATCH&&
    (preplay?WATCH_ITEM_PAGE===preplay&&location.hash===`#/item/${preplay.id}`:watchCurrentFile()===file);
  const current=()=>mount.isConnected&&ownsFile();
  const selectedAudio=()=>prePlaySelection(playbackFileContextForFile(file))?.audio
    ??file.playback_defaults?.audio?.selected_index??null;
  const itemState=AI_CAPTION_ITEM.get(file)||{};
  AI_CAPTION_ITEM.set(file,itemState);
  const refreshTracks=async(removedIndex=null)=>{
    const refresh=itemState.refresh={},operation=itemState.operation?.id;
    const fresh=()=>itemState.refresh===refresh&&itemState.operation?.id===operation&&ownsFile();
    const player=PLAYER,attachment=player?.mediaAttachment;
    const item=await api(`/items/${encodeURIComponent((preplay||owner.page).id)}`);
    if(!fresh())return;
    const updated=item.files?.find(row=>String(row.id)===String(file.id));
    if(!updated||updated.size!==file.size||updated.mtime!==file.mtime)return;
    const tracks=updated.subtitle_streams||[];
    if(preplay)aiCaptionRefreshPreplay(file,file.subtitle_streams||[],tracks,removedIndex);
    file.subtitle_streams=tracks;
    AI_CAPTION_OPTIONS.delete(file);
    try{
      await aiCaptionRefreshPlayerTracks(player,file,()=>fresh()&&PLAYER===player&&player?.mediaAttachment===attachment);
    }finally{
      if(fresh()){
        if(preplay){
          const parent=node.parentElement;
          if(parent){node.outerHTML=prePlayPickers(file);aiCaptionBindPreplay(parent,preplay);}
        }else watchRenderLedger();
      }
    }
  };
  const show=()=>{
    const op=itemState.operation;
    const message=aiCaptionActive(op)?`English · AI · ${Math.round((op.progress||0)*100)}%`:
      op?.state==="complete"?"English · AI is ready.":op?.state==="failed"?"AI subtitles could not finish.":"";
    for(const label of itemState.labels){
      if(label.isConnected)label.textContent=message;
      else itemState.labels.delete(label);
    }
  };
  (itemState.labels ||= new Set()).add(status);
  const poll=async()=>{
    if(itemState.polling||!ownsFile()||!aiCaptionActive(itemState.operation))return;
    itemState.polling=true;
    const id=itemState.operation.id;
    try{
      const operation=await api(aiCaptionOperationPath(id));
      if(!ownsFile()||itemState.operation.id!==id||operation.id!==id)return;
      itemState.operation=operation;
      show();
      if(operation.state==="complete")await refreshTracks();
    }catch(error){
      if(ownsFile()&&itemState.operation?.id===id){
        if(aiCaptionTerminalError(error)){
          itemState.operation=null;
          AI_CAPTION_OPTIONS.delete(file);
          show();
        }
        if(current())status.textContent=error.message;
      }
    }
    finally{
      if(aiCaptionActive(itemState.operation)){
        setTimeout(()=>{itemState.polling=false;void itemState.poll();},4000);
      }else itemState.polling=false;
    }
  };
  itemState.poll=poll;
  const start=async(route,quality)=>{
    if(itemState.starting||aiCaptionActive(itemState.operation))return;
    itemState.starting=true;
    panel.replaceChildren();
    status.textContent="Preparing English subtitles…";
    try{
      const body={request_id:translationUuid(),route,target:"en"};
      const audio=selectedAudio();
      if(audio!=null)body.audio_index=audio;
      if(quality)body.quality=quality;
      const operation=await api(aiCaptionPath(file),{method:"POST",body});
      if(auth!==AUTH_GENERATION)return;
      itemState.operation=operation;
      AI_CAPTION_OPTIONS.delete(file);
      show();
      if(aiCaptionActive(operation))void itemState.poll();
      if(operation.state==="complete")await refreshTracks();
    }catch(error){if(current())status.textContent=error.message;}
    finally{itemState.starting=false;}
  };
  const button=(text,action)=>{
    const control=document.createElement("button");
    control.type="button";control.className="ghost sm";control.textContent=text;
    control.addEventListener("click",action);
    panel.appendChild(control);
  };
  mount.querySelector("[data-ai-caption-open]")?.addEventListener("click",async()=>{
    panel.replaceChildren();
    try{
      const preferred=file.playback_defaults?.subtitle?.preferred_language||"en";
      const audio=selectedAudio();
      const options=await aiCaptionReadOptions(file,audio,preferred);
      if(!current()||selectedAudio()!==audio)return;
      if(aiCaptionActive(options?.operation)){
        itemState.operation=options.operation;
        show();
        void itemState.poll();
        return;
      }
      if(options?.allowed&&options.route){
        button(options.label||"AI subtitles",()=>void start("auto"));
        for(const choice of options.alternatives||[])button(choice.label,()=>void start(choice.route));
      }
      if(options?.search_online&&file.subtitle_search_enabled)button("Search online",()=>aiCaptionSearch(file,panel,options.target||preferred,refreshTracks));
      if(!panel.childElementCount)status.textContent=options?.blocked?.message||"No subtitle sources are available.";
    }catch(error){if(current())status.textContent=error.message;}
  });
  mount.querySelectorAll("[data-ai-caption-track]").forEach(control=>control.addEventListener("click",()=>{
    panel.replaceChildren();
    const track=(file.subtitle_streams||[]).find(track=>track.index===Number(control.dataset.aiCaptionTrack));
    if(!track)return;
    const context=playbackFileContextForFile(file),query={track_id:track.track_id};
    const timing=playbackFileApiPath(context,`subtitles/${track.index}/timing`,query);
    button("Redo at Best quality",()=>void start("audio","best"));
    const shift=async(delta)=>{
      try{
        const before=await api(timing);
        if(!current())return;
        const offset_ms=Math.max(-15000,Math.min(15000,before.offset_ms+delta));
        const saved=await api(timing,{method:"PUT",body:{offset_ms}});
        if(current())status.textContent=`Subtitle timing ${saved.offset_ms>0?"+":""}${saved.offset_ms} ms`;
      }catch(error){if(current())status.textContent=error.message;}
    };
    button("Earlier by 250 ms",()=>void shift(-250));
    button("Later by 250 ms",()=>void shift(250));
    button("Delete",async()=>{
      try{
        await api(playbackFileApiPath(context,`subtitles/${track.index}`,query),{method:"DELETE"});
        if(ownsFile())await refreshTracks(track.index);
      }catch(error){if(current())status.textContent=error.message;}
    });
  }));
  show();
  if(aiCaptionActive(itemState.operation))void poll();
}
