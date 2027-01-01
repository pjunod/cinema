"use strict";
// ---- audio sync (A/V offset) ----------------------------------------------
// Scoped to this player only. Every nudge restarts at the same position with
// the shift on that stream request; closing or starting another title resets.
function offsetLabel(ms){ return ms===0?"0 ms (no correction)":`${ms>0?"+":""}${ms} ms — audio plays ${ms>0?"later":"earlier"}`; }
function syncMenuHtml(){
  return `<div class="amsec">Audio sync</div>
    <div class="syncnow">${esc(offsetLabel(PLAYER.aoffset||0))}
      ${PLAYER.declared?`<div class="hint">container declares ${PLAYER.declared>0?"+":""}${PLAYER.declared} ms (already honored)</div>`:''}</div>
    <button onclick="nudgeSync(-250)">−250 ms · audio earlier</button>
    <button onclick="nudgeSync(-50)">−50 ms · audio earlier</button>
    <button onclick="nudgeSync(50)">+50 ms · audio later</button>
    <button onclick="nudgeSync(250)">+250 ms · audio later</button>
    ${PLAYER.aoffset? `<button onclick="setSync(0)">reset to 0</button>`:''}`;
}
function nudgeSync(d){ setSync((PLAYER.aoffset||0)+d); }
async function setSync(v){
  const me=PLAYER; if(!me||!me.fileId) return;
  PLAYER.aoffset=Math.max(-15000,Math.min(15000,Math.round(v)));
  const m=document.getElementById("pmenu");
  if(m&&m.classList.contains("on")&&m.dataset.kind==="settings") refreshPlayerSettingsMenu();
  toast("Audio sync: "+offsetLabel(PLAYER.aoffset));
  const video=document.getElementById("video");
  const pos=positionForPlaybackIntent(video,PLAYER);
  if(me.pendingMediaChange){
    beginPlaybackControlSeek(me,pos);
    return executePlaybackMediaChange(me,me.pendingMediaChange);
  }
  if(PLAYER.method==='direct_play'){
    // A direct file has nowhere to apply a correction, so this playback alone
    // moves onto the remux path. The next play still begins from its decision.
    PLAYER.method='remux';
    PLAYER.copyHls=useNativeHls(video);
  }
  // Cached VOD seeks stay inside the old recipe, so a seek alone cannot apply
  // a new audio offset. Rebuild the decision while preserving this intent.
  beginPlaybackControlSeek(me,pos);
  PENDING_ATTEMPT_REASON="audio-sync";
  play(me.fileId,me.title||"",Math.round(pos*1000),me.knownDur||0,me.meta);
}
// Subtitles. The VTT the server extracts carries the file's own timestamps. A
// stream that starts at an offset (a transcode, a copy-HLS session, a resumed
// remux) reports currentTime from that offset, so a plain <track> would run
// ahead by exactly the offset. Two paths: no offset → hand the <track> to the
// browser; offset → fetch the VTT once and re-add the cues shifted back, into
// one script-created track we keep reusing. pbTick() re-applies when the offset
// moves, since seeking a transcode restarts the session at a new position.
function subUrl(index,track=PLAYER?.subs?.find(row=>row.index===index)){
  const context=playbackFileContextForPlayer(PLAYER);
  const id=track?.downloaded_subtitle_id||track?.track_id;
  return tok(id&&context.source_ref.kind==="local"
    ? playbackFileUrl(context,"subs/stored.vtt",{track_id:id})
    : playbackFileUrl(context,`subs/${index}`));
}
function subLabelFor(s, index){ return s?subLabelMenu(s):("Subtitle "+(index+1)); }
function clearSubs(v){
  v._pgsOverlayCleanup?.();
  v._nativeSubtitleCleanup?.();
  [...v.querySelectorAll("track")].forEach(t=>t.remove());
  try{ for(const t of v.textTracks) t.mode="disabled"; }catch(e){}
}
function vttTime(s){
  const m=/^(?:(\d+):)?(\d{1,2}):(\d{2})(?:[.,](\d{1,3}))?$/.exec(String(s).trim());
  return m ? (+(m[1]||0))*3600+(+m[2])*60+(+m[3])+(+((m[4]||"0").padEnd(3,"0")))/1000 : null;
}
// Minimal WebVTT reader — enough for what ffmpeg emits: a WEBVTT header, blank
// -line-separated blocks, an optional cue id line, "start --> end [settings]",
// then the payload. Inline tags stay in the text for the browser to render.
function vttParse(text){
  const out=[];
  for(const b of String(text).replace(/\r\n?/g,"\n").split(/\n{2,}/)){
    const lines=b.split("\n").filter(l=>l.trim()!=="");
    const i=lines.findIndex(l=>l.includes("-->"));
    if(i<0) continue;                                   // WEBVTT header, NOTE, STYLE, REGION
    const parts=lines[i].split("-->");
    const st=vttTime(parts[0]);
    const rest=(parts[1]||"").trim().split(/\s+/);
    const en=vttTime(rest.shift()||"");
    const body=lines.slice(i+1).join("\n");
    if(st==null||en==null||en<=st||!body) continue;
    out.push({start:st,end:en,text:body});
  }
  return out;
}
// Keep this playback's track choice current, so an internal reopen (a quality
// change) reproduces what is on screen instead of falling back to the
// cold-start policy default. Same shape as a pre-play selection, because it is
// the same thing: what this one playback is watching.
function rememberPlaybackSelection(kind, index){
  if(!PLAYER) return;
  const selection=Object.assign({audio:null,subtitle:null}, PLAYER.preplay||{}, {[kind]:index});
  if(kind==="subtitle"){
    const track=PLAYER.subs?.find(row=>row.index===index);
    const id=track?.downloaded_subtitle_id||track?.track_id;
    if(selection.subtitleTiming?.trackId!==id)delete selection.subtitleTiming;
    if(id)selection.subtitleTrackId=id;
    else delete selection.subtitleTrackId;
  }
  PLAYER.preplay=selection;
}
function pgsOverlayTrack(track,v=null){ return track?.overlay==="pgs-v1"&&pgsOverlaySupported(v); }

// The server publishes sorted, non-overlapping, half-open source-time cues.
function pgsCueAt(cues,sourceMs){
  let lo=0,hi=cues.length;
  while(lo<hi){
    const mid=lo+Math.floor((hi-lo)/2);
    if(cues[mid].start_ms<=sourceMs)lo=mid+1;
    else hi=mid;
  }
  const cue=cues[lo-1];
  return cue&&sourceMs<cue.end_ms?cue:null;
}
function pgsAuthoredRect(videoWidth,videoHeight,rect,canvasWidth,canvasHeight){
  const videoScale=Math.min(rect.width/videoWidth,rect.height/videoHeight);
  const scale=Math.min(videoWidth*videoScale/canvasWidth,videoHeight*videoScale/canvasHeight);
  if(!Number.isFinite(scale)||scale<=0)return null;
  const width=canvasWidth*scale,height=canvasHeight*scale;
  return {left:rect.left+(rect.width-width)/2,top:rect.top+(rect.height-height)/2,width,height};
}
function pgsCueObjects(cue,generation){
  const within=(value,max)=>Number.isInteger(value)&&value>=0&&value<=max;
  const width=cue.canvas_width,height=cue.canvas_height;
  if(!within(width,4096)||!within(height,2160)||!width||!height
    ||!Array.isArray(cue.objects)||cue.objects.length>64)throw new Error("Invalid PGS cue");
  return cue.objects.map(object=>{
    const prefix="overlay/"+generation+"/objects/";
    if(typeof object.image!=="string"||!object.image.startsWith(prefix)
      ||!/^[a-f0-9]{64}\.png$/.test(object.image.slice(prefix.length))
      ||!within(object.x,width)||!within(object.y,height)
      ||!within(object.width,width-object.x)||!within(object.height,height-object.y)
      ||!object.width||!object.height)throw new Error("Invalid PGS object");
    return object;
  });
}
function attachPgsOverlay(v,me,index){
  me._pgsOverlayCleanup?.();
  const host=v.parentElement;
  if(!host)return;
  const context=playbackFileContextForPlayer(me),binding=me.fileContext,fileId=me.fileId;
  const attachment=me.mediaAttachment,serial=me.captionIntentSerial,auth=AUTH_GENERATION;
  const canvas=document.createElement("canvas"),drawing=canvas.getContext("2d");
  if(!drawing)return;
  canvas.className="pgs-overlay";
  canvas.hidden=true;
  canvas.setAttribute("aria-hidden","true");
  host.appendChild(canvas);
  const lifecycle=new AbortController();
  const options={signal:lifecycle.signal};
  const current=()=>!lifecycle.signal.aborted&&PLAYER===me&&me.mediaAttachment===attachment
    &&me.fileContext===binding&&me.fileId===fileId&&me.captionIntentSerial===serial
    &&me.curSub===index&&document.getElementById("video")===v&&AUTH_GENERATION===auth;
  let manifest=null,chosen=null,painted=null,request=null,frame=null,retry=null,unsupported=false;
  // Once a frame arrives, element events must not rewind cue selection.
  // A seek starts a new timeline and may land paused without another frame.
  let presentedTime=null;
  const refresh=()=>update(presentedTime??v.currentTime);
  const prepareDeadline=performance.now()+600_000;
  const resize=new ResizeObserver(layout);
  const clear=()=>{
    request?.abort();
    request=null;
    chosen=null;
    painted=null;
    canvas.hidden=true;
    drawing.clearRect(0,0,canvas.width,canvas.height);
  };
  const stop=()=>{
    lifecycle.abort();
    if(frame!=null)cancelPlaybackVideoFrame(v,frame);
    clearTimeout(retry);
    resize.disconnect();
    clear();
    canvas.remove();
    if(v._pgsOverlayCleanup===stop)v._pgsOverlayCleanup=null;
    if(me._pgsOverlayCleanup===stop)me._pgsOverlayCleanup=null;
  };
  function layout(){
    if(!painted)return;
    const box=v.getBoundingClientRect(),parent=host.getBoundingClientRect();
    const rect=pgsAuthoredRect(v.videoWidth,v.videoHeight,
      {left:box.left-parent.left,top:box.top-parent.top,width:box.width,height:box.height},
      painted.canvas_width,painted.canvas_height);
    canvas.hidden=!rect;
    if(rect)for(const edge of ["left","top","width","height"])canvas.style[edge]=rect[edge]+"px";
  }
  const sourceClock=(mediaTime)=>Math.round((mediaTime+(me.offset||0))*1000);
  const notice=()=>raisePlaybackSurface("degraded_notice",{title:"Couldn't load that subtitle overlay"});
  async function paint(cue,activeRequest){
    const images=await Promise.allSettled(pgsCueObjects(cue,manifest.generation).map(async object=>{
      const response=await api(playbackFileApiPath(context,"subs/"+index+"/"+object.image),
        {raw:true,signal:activeRequest.signal});
      const blob=await response.blob();
      if(activeRequest.signal.aborted)throw new Error("PGS cue changed");
      return {object,bitmap:await createImageBitmap(blob)};
    }));
    try{
      // The presented frame can enter a cue before currentTime catches up.
      // update owns selection and clear aborts it on seek or cue change.
      // The element clock can still expire a slow decode between frames.
      if(!current()||request!==activeRequest||activeRequest.signal.aborted||v.seeking
        ||!pgsOverlaySupported(v)||chosen!==cue||!(sourceClock(v.currentTime)<cue.end_ms))return;
      if(images.some(image=>image.status!=="fulfilled"))throw new Error("PGS object unavailable");
      canvas.width=cue.canvas_width;
      canvas.height=cue.canvas_height;
      for(const image of images){
        if(image.status!=="fulfilled")continue;
        const {object,bitmap}=image.value;
        drawing.drawImage(bitmap,object.x,object.y,object.width,object.height);
      }
      painted=cue;
      layout();
    }finally{
      for(const image of images)if(image.status==="fulfilled")image.value.bitmap.close();
    }
  }
  function update(mediaTime){
    if(!current()){stop();return;}
    if(!pgsOverlaySupported(v)||v.seeking){clear();return;}
    if(!manifest||v.readyState<2)return;
    const cue=pgsCueAt(manifest.cues,sourceClock(mediaTime));
    if(cue===chosen)return;
    clear();
    if(!cue)return;
    chosen=cue;
    const activeRequest=new AbortController();
    request=activeRequest;
    void paint(cue,activeRequest).catch(()=>{
      if(current()&&request===activeRequest&&!activeRequest.signal.aborted)notice();
    });
  }
  function arm(){
    frame=requestPlaybackVideoFrame(v,(_now,metadata)=>{
      frame=null;
      if(!v.seeking)presentedTime=metadata.mediaTime;
      refresh();
      if(current())arm();
    });
  }
  function surface(){
    if(!current()){stop();return;}
    const blocked=!pgsOverlaySupported(v);
    if(blocked&&!unsupported)raisePlaybackSurface("degraded_notice",
      {title:"Bitmap subtitles are unavailable in this presentation mode."});
    unsupported=blocked;
    refresh();
  }
  function retryManifest(delay){
    retry=setTimeout(loadManifest,Math.min(5000,Math.max(1000,delay||1000)));
  }
  async function loadManifest(){
    try{
      const response=await api(playbackFileApiPath(context,"subs/"+index+"/overlay.json"),
        {raw:true,signal:lifecycle.signal});
      const data=await response.json();
      if(!current())return;
      if(response.status===202&&performance.now()<prepareDeadline){
        retryManifest(data.retry_after_ms);
        return;
      }
      const sourceId=context.source_ref.kind==="local"?context.source_ref.file_id:context.source_file_id;
      if(response.status!==200||data.schema!==1||data.kind!=="pgs"||data.timebase!=="source_ms"
        ||typeof data.file_id!=="number"
        ||(Number.isSafeInteger(data.file_id)&&String(data.file_id)!==String(sourceId))||data.track_index!==index
        ||typeof data.generation!=="string"||!/^[a-f0-9]{64}$/.test(data.generation)
        ||!Array.isArray(data.cues)||data.cues.length>250_000)throw new Error("Invalid PGS manifest");
      manifest=data;
      refresh();
    }catch(error){
      if(!current())return;
      if(error.status===503&&performance.now()<prepareDeadline)retryManifest(1000);
      else notice();
    }
  }
  v._pgsOverlayCleanup=stop;
  me._pgsOverlayCleanup=stop;
  resize.observe(v);
  v.addEventListener("seeking",()=>{presentedTime=null;clear();},options);
  for(const event of ["seeked","loadeddata","timeupdate"])v.addEventListener(event,refresh,options);
  v.addEventListener("resize",layout,options);
  for(const event of ["enterpictureinpicture","leavepictureinpicture","webkitpresentationmodechanged",
    "webkitcurrentplaybacktargetiswirelesschanged","webkitbeginfullscreen","webkitendfullscreen"])
    v.addEventListener(event,surface,options);
  for(const event of ["fullscreenchange","webkitfullscreenchange"])document.addEventListener(event,surface,options);
  v.remote?.addEventListener("connect",surface,options);
  v.remote?.addEventListener("disconnect",surface,options);
  arm();
  void loadManifest();
}
async function setSub(index){
  closeMenu();
  const me=PLAYER; if(!me) return;
  endWait(false); // a viewer-directed track change supersedes stall recovery
  const video=/** @type {HTMLVideoElement|null} */(document.getElementById("video"));
  const want=(me.subs||[]).find(x=>x.index===index);
  const burnAction=PlaybackPolicy.subtitleBurnAction({
    requiresBurn:index>=0&&subNeedsBurn(want)
      &&!(want?.overlay==="pgs-v1"&&pgsOverlayTrack(want,video)), deliveredRange:me.deliveredRange,
    burnKeepsHdr10:!!me.burnKeepsHdr10&&me.method==='transcode'&&!me.copyHls
  });
  if(burnAction==="keep_hdr"){
    raisePlaybackSurface("degraded_notice",
      {title:"That subtitle requires an SDR burn-in. HDR playback was kept unchanged."});
    return false;   // nothing changed, so nothing to remember
  }
  if(typeof aiCaptionRetirePlayback==="function")aiCaptionRetirePlayback();
  if(typeof translationSelectSource==="function") translationSelectSource(me,index);
  else me.captionIntentSerial=(me.captionIntentSerial||0)+1;
  const position=positionForPlaybackIntent(video,me);
  me.curSub=index;
  if(burnAction==="burn"||me.burnedSub!=null){
    beginPlaybackControlSeek(me,position);
  }else{
    supersedePlaybackControlIntent(me,{preserveHlsStartup:
      !me.pendingOpenAttempt&&!me.retiringOpenAttempt&&!me.pendingMediaChange});
    notifyPlaybackControl();
  }
  rememberPlaybackSelection("subtitle", index);
  if(burnAction!=="burn"&&me.burnedSub!=null) return burnSub(null);
  if(burnAction==="burn") me.burnedSub=index;
  if(restartPendingPlaybackOpen(me,"subtitle")) return true;
  if(burnAction==="burn"){ await burnSub(index); return true; }
  if(me.burnedSub!=null){
    // Leaving a burned track behind: the picture still has it drawn on, so
    // "off" also has to be a restart.
    return burnSub(index>=0?index:null);
  }
  notifyPlaybackControl();
  return attachPlaybackSubtitle(video,me,index);
}
// Apply an existing subtitle choice to its current media element. A stream
// handoff or offset change needs fresh rendition/track state without issuing
// a viewer command that would supersede the handoff's reserved recipe.
// A reopen that replaces the media attachment in place (the direct-play stall
// restart) keeps the text <track>s on the element, but resetMediaSource tears
// a PGS overlay down with the old attachment. Attach it to the new one.
function reattachPgsOverlay(v,me){
  if(!(me?.curSub>=0)||me.burnedSub!=null||me._pgsOverlayCleanup) return false;
  if((me.subs||[]).find(s=>s.index===me.curSub)?.overlay!=="pgs-v1") return false;
  void attachPlaybackSubtitle(v,me,me.curSub);
  return true;
}
async function attachPlaybackSubtitle(v,me,index,loadedVtt=null,parsed=null){
  if(!v||!me||PLAYER!==me||me.curSub!==index||document.getElementById("video")!==v) return;
  const captionSerial=me.captionIntentSerial;
  const attachment=me.mediaAttachment,auth=typeof AUTH_GENERATION==="undefined"?null:AUTH_GENERATION;
  pbSyncSubIcon();
  clearSubs(v);
  if(!Number.isInteger(index)||index<0||me.burnedSub!=null){ me._subOff=null; return; }
  const off=me.offset||0;
  me._subOff=off;                       // set before awaiting: stops pbTick re-firing
  const s=(me.subs||[]).find(x=>x.index===index);
  if(s?.overlay==="pgs-v1"){
    if(pgsOverlayTrack(s,v))attachPgsOverlay(v,me,index);
    else raisePlaybackSurface("degraded_notice",{title:"Bitmap subtitles are unavailable in this presentation mode."});
    return;
  }
  let timing=me.preplay?.subtitleTiming;
  if(timing?.external&&timing.audioIndex!==translationAttachedAudioOrdinal(me)){
    delete me.preplay.subtitleTiming;
    timing=undefined;
  }
  const applies=timing&&auth!=null&&timing.auth===auth&&String(timing.fileId)===String(me.fileId)
    &&timing.trackId===s?.downloaded_subtitle_id;
  const delayMs=applies?timing.delayMs:0;
  const rate=applies&&timing.external?timing.rate:1;
  const nativeOrdinal=nativeHlsSubtitleOrdinal(me,index);
  if(me.sessionId&&nativeOrdinal>=0){
    if(me.hls){
      me.hls.subtitleDisplay=true;
      me.hls.subtitleTrack=nativeOrdinal;
    }else if(v.textTracks){
      // Native HLS may register its tracks after the recipe attaches. Own the
      // registration edge with this attachment, not another viewer command.
      const tracks=v.textTracks;
      const cleanup=()=>{
        tracks.removeEventListener?.("addtrack",select);
        if(v._nativeSubtitleCleanup===cleanup)v._nativeSubtitleCleanup=null;
      };
      const select=()=>{
        if(PLAYER!==me||me.curSub!==index||me.captionIntentSerial!==captionSerial
          ||me.mediaAttachment!==attachment||document.getElementById("video")!==v
          ||(auth!=null&&auth!==AUTH_GENERATION)){cleanup();return;}
        const track=tracks[nativeOrdinal];
        if(!track)return;
        track.mode="showing";
        cleanup();
      };
      v._nativeSubtitleCleanup=cleanup;
      tracks.addEventListener?.("addtrack",select);
      select();
    }
    return;
  }
  // These cues are ours, though the stream may carry the same track. Tell
  // hls.js to show none of its renditions.
  if(me.hls) me.hls.subtitleTrack=-1;
  if(!off&&!delayMs&&rate===1&&loadedVtt==null){
    const tr=document.createElement("track");
    tr.kind="subtitles"; tr.dataset.idx=index; tr.srclang=(s&&s.language)||"und";
    // hls.js adopts a labelled track whose name and language match one of its
    // renditions: it empties ours, or adds each line to it a second time. It
    // passes over a track without a label.
    if(!me.hls) tr.label=subLabelFor(s,index);
    tr.src=subUrl(index);
    v.appendChild(tr);
    // Setting mode triggers the fetch; do it after the element registers.
    setTimeout(()=>{ if(PLAYER===me && me.curSub===index && me.captionIntentSerial===captionSerial && me.mediaAttachment===attachment && document.getElementById("video")===v && (auth==null||auth===AUTH_GENERATION) && tr.track) tr.track.mode="showing"; },30);
    return;
  }
  let text=loadedVtt;
  let changed=false;
  try{
    if(text==null){
      const r=await fetch(subUrl(index));
      if(!r.ok) throw new Error("HTTP "+r.status);
      text=await r.text();
      if(applies&&timing.external&&timing.match){
        changed=await externalTimingDigest(text)!==timing.match.vtt_sha256;
      }
    }
    if(!parsed&&s?.downloaded_subtitle_id?.startsWith("provider:"))parsed=await externalTimingCues(text);
  }catch(err){
    if(PLAYER===me && me.curSub===index && me.captionIntentSerial===captionSerial) toast("Couldn't load that subtitle track");
    return;
  }
  if(PLAYER!==me || document.getElementById("video")!==v || me.curSub!==index || me.captionIntentSerial!==captionSerial || me.mediaAttachment!==attachment || (auth!=null&&auth!==AUTH_GENERATION) || (me.offset||0)!==off) return;  // switched away mid-fetch
  if(me.preplay?.subtitleTiming!==timing)return;
  // A confirmed HLS switch can mutate the existing attachment in place.
  if(applies&&timing.external&&timing.audioIndex!==translationAttachedAudioOrdinal(me)){
    externalTimingAudioChanged(me);
    return;
  }
  if(changed){
    delete me.preplay.subtitleTiming;
    toast("Subtitles changed. Original timing restored.");
    return renderPlaybackVtt(v,text,off,parsed);
  }
  if(applies&&timing.external)EXTERNAL_TIMING_ORIGINALS.set(timing,text);
  renderPlaybackVtt(v,text,off-delayMs/1000,parsed,rate);
}
function renderPlaybackVtt(v,text,off,parsed=null,rate=1){
  const Cue=window.VTTCue||window.TextTrackCue;
  if(!Cue)return false;
  // One script track per <video>, reused: a script-created track can't be
  // removed, so re-adding one per seek would pile them up over a session.
  if(!v._vsubs) v._vsubs=v.addTextTrack("subtitles","");
  const track=v._vsubs;
  // A disabled track reports `cues` as null, so the old cues would survive the
  // clear and stack up behind the new ones — wake it before emptying it.
  if(track.mode==="disabled") track.mode="hidden";
  try{
    while(track.cues && track.cues.length) track.removeCue(track.cues[0]);
    for(const c of parsed||vttParse(text)){
      const en=(parsed?c.endTime:c.end)*rate-off;
      if(en<=0)continue;
      const st=Math.max(0,(parsed?c.startTime:c.start)*rate-off);
      if(parsed){
        c.startTime=st;
        c.endTime=en;
        track.addCue(c);
      }else track.addCue(new Cue(st,en,c.text));
    }
    track.mode="showing";
    return true;
  }catch(error){
    track.mode="disabled";
    return false;
  }
}
// Re-open the stream as a transcode with `index` burned into the picture, or
// with nothing burned when `index` is null.
//
// This is the one subtitle action that costs a stream restart, and it is
// unavoidable: a burned subtitle is part of the frames, so changing it means
// changing the frames. It also forces a transcode even on a file that was
// direct-playing happily — you cannot draw on a stream you are copying.
async function burnSub(index){
  const v=document.getElementById("video"); if(!v||!PLAYER) return;
  endWait(false);
  const me=PLAYER;
  const pos=positionForPlaybackIntent(v,me);
  // Burning nothing is not a transcode wish. This used to open another
  // transcode session with no burn in it — so a viewer who turned subtitles
  // OFF stayed in the re-encode the burn had forced, at the burn's resolution,
  // forever. Go back through the decision instead: that is what restores the
  // direct play / remux (and the picture) the burn took away. The one-shot
  // flag stops play() from re-applying the default track, which on a film
  // whose default is the forced bitmap track would burn it straight back in.
  if(index==null){
    me.burnedSub=null;
    me.pendingMediaChange=null;
    PENDING_ATTEMPT_REASON="subtitle-off";
    PENDING_DEFAULT_SUB_OFF=true;
    toast("Subtitles off");
    play(me.fileId, me.title||"", Math.round(pos*1000), me.knownDur||0, me.meta);
    return;
  }
  me.curSub=index;
  me.burnedSub=index;
  pbSyncSubIcon();
  const s=(me.subs||[]).find(x=>x.index===index);
  raisePlaybackSurface("client_preparing",{title:"Burning in subtitles…",
    detail:`${subLabelFor(s,index)} — this format is a picture, so the server draws it in`});
  // The overlay's Reason row otherwise keeps quoting the /decision verdict —
  // "forced original quality (no video transcode)" — over a session that IS a
  // transcode, which sent a whole debugging session in the wrong direction.
  // The decision was about the FILE; this line is about the session.
  me.reasons=[`subtitle burn-in (${subLabelFor(s,index)}) — drawing subtitles into the picture forces a re-encode`
              +(sessionHeight()?(qualityForce()==="original"
                  ?" · kept at source resolution (Original)"
                  :" · kept at source resolution (the verdict was to send the source)"):"")];
  const attached=await requestPlaybackMediaChange(me,{method:'transcode',copyHls:false,reason:"subtitle-burn"});
  if(attached) toast("Subtitles: "+subLabelFor(s,index));
}
// Cycle Off → each track → Off (the 'c' hotkey and the CC button's long game).
async function cycleSub(){
  if(!PLAYER||!PLAYER.subs||!PLAYER.subs.length) return;
  const idxs=PLAYER.subs.map(s=>s.index);
  const at=idxs.indexOf(PLAYER.curSub);
  const next=at<0?idxs[0]:(at+1>=idxs.length?-1:idxs[at+1]);
  const changed=await setSub(next);
  if(changed===false) return;
  const s=PLAYER.subs.find(x=>x.index===next);
  toast("Subtitles: "+(next<0?"off":subLabelFor(s,next)));
}
// A split copy master advertises every soundtrack as an alternate on the one
// hls.js attachment (STABLE-RENDITION-ID "a<audio index>"). Changing language
// then selects a rendition; the session, element and video keep playing.
function splitAudioTrackFor(p,idx){
  const hls=p&&p.hls, track=p&&p.audio&&p.audio[idx];
  if(!hls||!track||!Array.isArray(hls.audioTracks)||hls.audioTracks.length<2) return -1;
  const want="a"+track.index;
  return hls.audioTracks.findIndex(t=>t&&t.attrs&&t.attrs["STABLE-RENDITION-ID"]===want);
}
// The requested and the confirmed selection are kept apart: only a switch
// hls.js confirms on this attachment commits the menu, preference and the
// generated-caption language. Late events for a superseded choice are ignored.
function requestSplitAudio(me,idx,alternate){
  me.requestedAudio={index:idx,track:alternate,hls:me.hls};
  me.hls.audioTrack=alternate;
}
function splitAudioSwitched(me,hls,trackId){
  if(me?.hls===hls){
    me.selectedAudioRendition=hls.audioTracks?.[trackId]?.attrs?.['STABLE-RENDITION-ID']||null;
  }
  const want=me&&me.requestedAudio;
  if(!want||want.hls!==hls||me.hls!==hls||want.track!==trackId) return;
  me.requestedAudio=null;
  if(typeof aiCaptionRetirePlayback==="function")aiCaptionRetirePlayback();
  if(typeof translationRetire==="function")translationRetire("audio changed");
  me.curAudio=want.index;
  const track=me.audio[want.index];
  const attachment=me.mediaAttachment||me.retainedCaptionAttachment;
  if(attachment&&track)attachment.audioOrdinal=track.index;
  if(typeof externalTimingAudioChanged==="function")externalTimingAudioChanged(me);
  rememberPlaybackSelection("audio", track?track.index:want.index);
  renderPlayerInfo();
  toast("Audio: "+(langName(track&&track.language)||("Track "+(want.index+1))));
}
// A soundtrack that cannot be prepared leaves the incumbent audible.
function splitAudioRefused(me,hls,trackId){
  const want=me&&me.requestedAudio;
  if(!want||want.hls!==hls||me.hls!==hls||want.track!==trackId) return;
  me.requestedAudio=null;
  const incumbent=splitAudioTrackFor(me,me.curAudio);
  if(incumbent>=0&&hls.audioTrack!==incumbent) hls.audioTrack=incumbent;
  renderPlayerInfo();
  toast("That soundtrack could not be prepared; keeping the current one");
}
async function switchAudio(idx){
  closeMenu();
  const me=PLAYER, v=document.getElementById("video");
  if(me&&me.requestedAudio&&idx===me.curAudio){
    // Back to the incumbent before the pending choice confirmed.
    const incumbent=splitAudioTrackFor(me,idx);
    me.requestedAudio=null;
    if(incumbent>=0&&me.hls.audioTrack!==incumbent) me.hls.audioTrack=incumbent;
    return;
  }
  if(!me||!v||idx===me.curAudio) return;
  const alternate=splitAudioTrackFor(me,idx);
  if(alternate>=0){ requestSplitAudio(me,idx,alternate); return; }
  if(typeof selectNativeAudio==='function'&&selectNativeAudio(v,me,idx)) return;
  if(typeof aiCaptionRetirePlayback==="function")aiCaptionRetirePlayback();
  if(typeof translationRetire==="function")translationRetire("audio changed");
  me.curAudio=idx;
  renderPlayerInfo();
  const track=me.audio[idx]; const aidx=track?track.index:idx;
  rememberPlaybackSelection("audio", aidx);
  const announce=()=>toast("Audio: "+(langName(track&&track.language)||("Track "+(idx+1))));
  // The reopen, sampled when it runs: a prepared ask that falls back has let
  // the incumbent play on, and reopening at the tap would jump backwards.
  const reopen=async()=>{
    if(PLAYER!==me) return false;
    endWait(false); // cancel a timer armed for the stream this switch replaces
    beginPlaybackControlSeek(me,positionForPlaybackIntent(v,me));
    if(restartPendingPlaybackOpen(me,"audio")) return false;
    const attached=await requestPlaybackMediaChange(me,{method:me.method==='transcode'?'transcode':'remux',
      copyHls:!!me.copyHls,reason:"audio"});
    if(attached) announce();
    return attached;
  };
  // A soundtrack this attachment cannot switch in place is a new recipe. Ask
  // for it as a directed change, so the incumbent keeps playing while the
  // server prepares the successor; a decline or timeout takes the reopen.
  if(preparedHandoffOffered(me)&&directedChangeIncumbentReady(me,v)){
    const outcome=await requestQualityChange(me,"audio",reopen);
    if(outcome==="prepared") announce();
    return;
  }
  await reopen();
}


// External timing belongs to one playback. The provider ID survives a
// catalog reorder and the attached audio ordinal scopes the speech clock.
function externalTimingTrack(player){
  const track=player?.subs?.find(s=>s.index===player.curSub);
  return track&&!track.ai&&track.source==="downloaded"&&track.downloaded_subtitle_id?.startsWith("provider:")
    &&player.burnedSub==null&&playbackFileContextForPlayer(player).source_ref.kind==="local"?track:null;
}
function externalTimingCurrent(player,track){
  const state=player.preplay?.subtitleTiming;
  return state?.external&&state.auth===AUTH_GENERATION&&state.fileId===String(player.fileId)
    &&state.trackId===track.downloaded_subtitle_id&&state.audioIndex===translationAttachedAudioOrdinal(player)?state:null;
}
function externalTimingMenu(player){
  const track=externalTimingTrack(player);
  if(!track)return "";
  const current=externalTimingCurrent(player,track);
  const audio=translationAttachedAudioOrdinal(player);
  const automatic=audio!=null&&audio>=0&&!track.forced;
  return `<div class="amsec">Subtitle timing · this playback</div>
    ${current?`<div class="menunote">${current.delayMs} ms · ${current.rate.toFixed(5)}×${current.match?` · ${Math.round(current.match.confidence*100)}% matched`:""}</div>`:""}
    ${automatic?`<button type="button" onclick="changeExternalTiming('match')">Match speech<small>I’m listening to the original dialogue</small></button>`:""}
    <button type="button" onclick="changeExternalTiming(-250)">Earlier by 250 ms</button>
    <button type="button" onclick="changeExternalTiming(250)">Later by 250 ms</button>
    ${current?.match?`<button type="button" onclick="changeExternalTiming('undo')">Undo speech match</button>`:""}
    ${current?`<button type="button" onclick="changeExternalTiming('reset')">Restore original timing</button>`:""}`;
}

async function externalTimingDigest(text){
  const hash=await cinemaDiagnosticSHA256(new TextEncoder().encode(text));
  return Array.from(new Uint8Array(hash),byte=>byte.toString(16).padStart(2,"0")).join("");
}

const EXTERNAL_TIMING_REQUESTS=new WeakMap();
const EXTERNAL_TIMING_ORIGINALS=new WeakMap();
function externalTimingAudioChanged(player){
  EXTERNAL_TIMING_REQUESTS.delete(player);
  const timing=player.preplay?.subtitleTiming;
  if(!timing?.external||timing.audioIndex===translationAttachedAudioOrdinal(player))return;
  delete player.preplay.subtitleTiming;
  if(PLAYER!==player||timing.auth!==AUTH_GENERATION||timing.fileId!==String(player.fileId)
    ||timing.trackId!==externalTimingTrack(player)?.downloaded_subtitle_id)return;
  // The unshifted source is still available even if the network went away.
  void attachPlaybackSubtitle(document.getElementById("video"),player,player.curSub,EXTERNAL_TIMING_ORIGINALS.get(timing));
}

async function changeExternalTiming(action){
  const player=PLAYER,track=externalTimingTrack(player),video=document.getElementById("video");
  if(!track||!video||!player.mediaAttachment)return;
  const audioIndex=translationAttachedAudioOrdinal(player),trackId=track.downloaded_subtitle_id;
  const auth=AUTH_GENERATION,fileId=String(player.fileId),attachment=player.mediaAttachment,serial=player.captionIntentSerial;
  const request={};
  EXTERNAL_TIMING_REQUESTS.set(player,request);
  const current=()=>PLAYER===player&&EXTERNAL_TIMING_REQUESTS.get(player)===request
    &&auth===AUTH_GENERATION&&document.getElementById("video")===video&&String(player.fileId)===fileId
    &&player.mediaAttachment===attachment&&player.captionIntentSerial===serial
    &&externalTimingTrack(player)===track&&translationAttachedAudioOrdinal(player)===audioIndex;
  closeMenu();
  const before=externalTimingCurrent(player,track);
  let match=before?.match,manualMs=before?.manualMs||0;
  try{
    if(action==="match"){
      if(track.forced||audioIndex==null||audioIndex<0)return;
      match=await api(playbackFileApiPath(playbackFileContextForPlayer(player),`subtitles/${track.index}/timing`,
        {track_id:trackId,sync_audio_index:audioIndex,original_dialogue:true}));
      if(!current())return;
      if(match?.track_id!==trackId||match.audio_index!==audioIndex||!Number.isSafeInteger(match.offset_ms)
        ||Math.abs(match.offset_ms)>15000||!Number.isFinite(match.rate)||match.rate<0.95||match.rate>1.05
        ||!Number.isFinite(match.confidence)||match.confidence<0.8||match.confidence>1)
        throw Error("No confident match for this audio.");
    }else if(action==="undo")match=null;
    else if(action==="reset"){match=null;manualMs=0;}
    else if(action===250||action===-250)manualMs=Math.max(-15000,Math.min(15000,manualMs+action));
    else return;
    // Fetch before changing the active selection. A network failure leaves
    // the current subtitles attached, with their former timing.
    const response=await fetch(subUrl(track.index,track));
    if(!response.ok)throw Error("Could not load the external subtitles.");
    const text=await response.text();
    if(match&&await externalTimingDigest(text)!==match.vtt_sha256)
      throw Error("Subtitles changed. Match the current track again.");
    if(!current())return;
    if(!/^\uFEFF?WEBVTT(?:[ \t][^\r\n]*)?(?:\r?\n|$)/.test(text))throw Error("Invalid subtitle track.");
    const parsed=await externalTimingCues(text);
    if(!current())return;
    const delayMs=(match?.offset_ms||0)+manualMs,rate=match?.rate||1;
    rememberPlaybackSelection("subtitle",track.index);
    if(match||manualMs)player.preplay.subtitleTiming={external:true,auth,fileId,trackId,audioIndex,manualMs,match,delayMs,rate};
    else delete player.preplay.subtitleTiming;
    if(player.hls)player.hls.subtitleTrack=-1;
    await attachPlaybackSubtitle(video,player,track.index,text,parsed);
    if(current())toast(match?`Speech match ${Math.round(match.confidence*100)}% · ${delayMs} ms · ${rate.toFixed(5)}×`:`Subtitle timing ${delayMs} ms`);
  }catch(error){if(current())toast(error.message);}
}

// Let the browser parse WebVTT settings, then move the actual VTTCues
// into the reusable playback track. Only their two clock values change.
async function externalTimingCues(text){
  const media=document.createElement("video"),tr=document.createElement("track");
  const url=URL.createObjectURL(new Blob([text],{type:"text/vtt"}));
  let timer;
  try{
    await new Promise((resolve,reject)=>{
      tr.onload=()=>resolve(true);
      tr.onerror=()=>reject(Error("Invalid subtitle track."));
      timer=setTimeout(()=>reject(Error("Could not read subtitle cues.")),10000);
      tr.src=url;
      media.appendChild(tr);
      tr.track.mode="hidden";
    });
    const cues=Array.from(tr.track.cues||[]);
    if(!cues.length)throw Error("No readable subtitle cues.");
    for(const cue of cues)tr.track.removeCue(cue);
    return cues;
  }finally{
    clearTimeout(timer);
    tr.remove();
    URL.revokeObjectURL(url);
  }
}
