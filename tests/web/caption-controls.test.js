"use strict";
const test=require("node:test"),assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path"),vm=require("node:vm");
const WEB=path.join(__dirname,"../../crates/plurxd/src/web");
const surfaceSource=fs.readFileSync(path.join(WEB,"player/surface.js"),"utf8");
const surfaceHistoryDeclaration=require("../vendor/acorn.js").parse(surfaceSource,{ecmaVersion:"latest"}).body.find(node=>node.type==="FunctionDeclaration"&&node.id.name==="playbackSurfaceHistoryText");
assert.ok(surfaceHistoryDeclaration,"the shipped surface history formatter exists");
const surfaceHistorySource=surfaceSource.slice(surfaceHistoryDeclaration.start,surfaceHistoryDeclaration.end);
const FILE="9007199254740993",JOB="11111111-1111-4111-8111-111111111111",SESSION="44444444-4444-4444-8444-444444444444",CAPTION="a".repeat(64),MODEL="opus-mt-mul-en";
const config=()=>({version:1,revision:"3",enabled:false,model_id:MODEL,target_language:"en"});
const sourceOptions=()=>({version:1,file_id:FILE,source_size:"9007199254740995",source_mtime:"9007199254740997",subtitles:[{index:7,language:"en",title:"English",text_eligible:true,downloaded_subtitle_id:CAPTION}],configuration:config(),model_id:MODEL,input_languages:["ja","de"],workers:[],permissions:{read:true,create:true},server_now_ms:1000});
const translationResult=()=>({file_id:FILE,subtitle_index:3,downloaded_subtitle_id:CAPTION,language:"en"});
const decision=()=>({subtitles:[{index:7,source:"downloaded",text:true,language:"en",title:"Translated English",downloaded_subtitle_id:CAPTION}]});
const response=(data,status=200)=>new Response(JSON.stringify(data),{status,headers:{"content-type":"application/json"}});
function element(){return Object.assign(new EventTarget(),{textContent:"",innerHTML:"",hidden:false,disabled:false,isConnected:true,value:"",checked:false,children:[],dataset:{},classList:{contains:()=>false,add(){},remove(){},toggle(){}},appendChild(child){this.children.push(child);},replaceChildren(...children){this.children=children;},querySelector(selector){return this.fields?.[selector]||null;},querySelectorAll(){return [];},focus(){},scrollIntoView(){},setAttribute(){},hasAttribute(){return false;}});}
function harness(kind="local"){
  let timer=0;const timers=new Map(),calls=[],selected=[],panel=element(),setup=element(),shared=element(),video=element(),fields={};
  const schedule=(run,delay,repeat=false)=>{const id=++timer;timers.set(id,{run,delay,repeat});return id;};
  for(const name of ["status","source","language","confirm","start","stop","retry","use","worker","install","test","refresh","refresh-choices","save","save-status","enabled"])fields[`[data-text-${name}]`]=element();fields.form=element();
  for(const name of ["status","choices","use","refresh"])fields[`[data-shared-caption-${name}]`]=element();
  panel.fields=fields;setup.fields=fields;shared.fields=fields;
  const file={id:FILE,available:true,video_codec:"h264",subtitle_streams:[],audio_streams:[],filename:"fixture.mkv",audio_streams:[]};
  const nodes={"watch-subtitle-text-translation":panel,"text-subtitle-translation-settings":setup,"watch-shared-captions":shared,video,pmenu:element(),statsov:element(),player:element()};
  // Whole shipped rows register browser lifecycle listeners during loading.
  const window=new EventTarget(),document=Object.assign(new EventTarget(),{activeElement:null,getElementById:id=>nodes[id]||null,createElement:()=>element()});
  const ctx=vm.createContext({console,TextEncoder,TextDecoder,Uint8Array,Map,Set,BigInt,Response,AbortController,URLSearchParams,Date,performance:{now:()=>1000},API:"/api/v1",AUTH_GENERATION:1,TOKEN:"token-fixture",PAGE_RENDER_GENERATION:1,ME:{is_admin:true},location:{hash:"#/watch/1"},window,document,localStorage:{getItem:()=>null,setItem(){}},setTimeout:(run,delay)=>schedule(run,delay),clearTimeout:id=>timers.delete(id),setInterval:(run,delay)=>schedule(run,delay,true),clearInterval:id=>timers.delete(id),esc:value=>String(value).replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll(">","&gt;").replaceAll('"',"&quot;"),toast(){},fmtMbps:()=>"",fmtSize:()=>"",fmtDur:()=>"",fmtBytes:()=>"",fmtChannels:()=>"",clockFromSec:()=>"00:00",langName:value=>value,audioFactLabel:()=>"Audio",subFactLabel:()=>"Subtitle",currentCapsDocument:()=>({version:2}),watchCurrentFile:()=>file,watchCanGenerateSubtitles:()=>false,watchGenerationAction:()=>"",watchSelectedAudio:()=>-1,watchSelectedSub:()=>-1,translationSelected:()=>false,playbackOwnsAttachedMedia:()=>false,playerRangeBadge:()=>null,preparedSwitchLedger:()=>({}),decodePredictionLabel:()=>"Unknown",currentDecodePrediction:()=>null,statsRunwayTone:()=>"muted",PlaybackPolicy:{controlLeaseMode:()=>"none",controlLeasePresentation:()=>({ownership:"none",label:"none"}),surfaceEntersFailedRouting:()=>false},PLAYBACK_SURFACE:{surface:{kind:"normal"},history:[]},pbSyncSubIcon(){},watchRenderLedger(){},fetch:async(url,init)=>{calls.push({url,init});return ctx.respond(url,init);},respond:()=>response({})});
  for(const script of ["core/file-context.js","player/subtitle-translation.js","player/subtitle-text-translation.js","player/shared-subtitle-captions.js","player/ai-subtitles.js","player/audio-sync.js","detail/watch-browser.js","player/menus.js","player/stats.js","pages/settings-developer.js"])vm.runInContext(fs.readFileSync(path.join(WEB,script),"utf8"),ctx,{filename:script});
  vm.runInContext(surfaceHistorySource,ctx,{filename:"player/surface.js"});
  // Selection is the adoption boundary under observation, after row declarations.
  ctx.setSub=async index=>{selected.push(index);ctx.PLAYER.curSub=index;};
  let fileContext;
  if(kind==="local")fileContext=ctx.withPlaybackFileSession(ctx.localPlaybackFileContext(FILE),SESSION);
  else{
    const reference={import_id:JOB,server_id:"22222222-2222-4222-8222-222222222222",catalogue_epoch:"33333333-3333-4333-8333-333333333333",library_id:"7",item_id:FILE};
    const revision="b".repeat(64),detail={file_base:`/api/v1/shared/imports/${JOB}/files/${"L".repeat(236)}`,file_id:FILE,revision,reference:{item:reference,file_id:FILE,revision,lifecycle_generation:1n}};
    fileContext=ctx.sharedPlaybackFileContextFromDetail(reference,detail);
  }
  file.fileContext=fileContext;
  ctx.PLAYER={fileId:FILE,fileContext,curSub:-1,curAudio:0,audio:[{index:0}],subs:[],mediaAttachment:{},started:true};ctx.WATCH={page:{files:[file],playable:file},accepted:false};ctx.file=file;
  return {ctx,calls,selected,file,panel,setup,shared,fields};
}
function useState(h){const {ctx,panel,fields}=h;fields["[data-text-source]"].value="0";fields["[data-text-language]"].value="ja";fields["[data-text-confirm]"].checked=true;const state=ctx.textTranslationState("watch",panel);state.player=ctx.PLAYER;state.fileContext=ctx.playbackFileContextForPlayer(ctx.PLAYER);state.fileId=ctx.playbackFileContextForPlayer(ctx.PLAYER).source_ref.file_id;state.options={...sourceOptions(),subtitles:[{index:0,language:"ja",text_eligible:true}]};state.operation={job_id:JOB,source_size:"9007199254740995",source_mtime:"9007199254740997",source_index:0,source_language:"ja",selectionKey:ctx.textTranslationSelectionKey(state)};state.job={version:1,job_id:JOB,state:"succeeded",phase:"succeeded",retryable:false,progress:{completed:1,total:1},result:translationResult()};ctx.seed=state;vm.runInContext("SUBTITLE_TEXT_TRANSLATION=seed",ctx);return state;}
const settle=()=>new Promise(resolve=>setImmediate(resolve));

test("Developer setup keeps the text preference available when worker readiness is unknown",async()=>{
  const h=harness();h.ctx.respond=(url,init)=>init.method==="PUT"?response({...config(),revision:"4",enabled:true}):url.endsWith("/config")?response(config()):response({version:1,catalog:{version:1,model_id:MODEL,adapter_contract:"fixture",bundle_digest:"b".repeat(64),model_sha256:"c".repeat(64)},workers:[],server_now_ms:1000});
  await h.ctx.openTextTranslationSettings();assert.match(h.setup.innerHTML,/Enable subtitle text translation/);assert.match(h.setup.innerHTML,/Readiness does not change this saved preference/);assert.equal(vm.runInContext("TEXT_TRANSLATION_SETUP.saved.enabled",h.ctx),false);
  h.fields["[data-text-enabled]"].checked=true;await h.ctx.saveTextTranslationSettings();const save=h.calls.find(call=>call.init.method==="PUT");assert.ok(save);assert.equal(JSON.parse(save.init.body).enabled,true);
  h.ctx.setCard=(html)=>html;h.ctx.cardHead=(...args)=>args.join(" ");h.ctx.devGraduation=()=>"";
  const card=h.ctx.subtitleTranslationCard();assert.match(card,/openTextTranslationSettings\(\)/);assert.match(card,/text-subtitle-translation-settings/);
});

test("shared captions stay discoverable with no subtitle tracks and expose read-only menu controls",()=>{
  const h=harness("shared"),ledger=h.ctx.watchLedgerHtml(),menu=h.ctx.captionActionsMenu();
  assert.deepEqual(h.file.subtitle_streams,[]);assert.match(ledger,/<dt>Subtitles<\/dt>/);assert.match(ledger,/Available AI captions/);assert.doesNotMatch(ledger,/Translate existing subtitles/);
  assert.match(menu,/Available AI captions/);assert.doesNotMatch(menu,/openPlayerCaptionControls\('text'\)/);
  h.file.subtitle_streams=[{index:1,language:"en"}];assert.match(h.ctx.watchTranslationAction(h.file),/Available AI captions/);
  for(const suffix of ["subtitle-text-translation/options","subtitles/0/translation"])assert.throws(()=>h.ctx.playbackFileApiPath(h.ctx.PLAYER.fileContext,suffix),/Invalid playback file context/);
});

test("local player menus offer the server-selected AI subtitle route",async()=>{
  const h=harness("local"), requests=[];
  h.ctx.api=async path=>{requests.push(path);return {target:"en",allowed:true,route:"text",label:"Translate its other subtitles",existing_index:null};};
  const audio=h.ctx.translationAttachedAudioOrdinal(h.ctx.PLAYER);
  await h.ctx.aiCaptionReadOptions(h.file,audio);
  const menu=h.ctx.captionActionsMenu();
  assert.match(menu,/aiCaptionStartPlayback\(\)/);
  assert.match(menu,/Translate its other subtitles/);
  assert.doesNotMatch(menu,/openPlayerCaptionControls/);
  assert.equal(requests.length,1);
  assert.match(requests[0],/\/ai-subtitles\?target=en/);
  const fullscreen = fs.readFileSync(path.join(WEB,"player/projection-chrome.js"),"utf8");
  assert.doesNotMatch(fullscreen,/watchGenerationAction|data-watch-generate/);
});

test("watch ledger labels selected generated and translated captions from the current owner",()=>{
  const h=harness("shared");h.ctx.captionFixture={player:h.ctx.PLAYER,task:"transcribe",outputLanguage:"ja"};vm.runInContext("SHARED_CAPTION_READER=captionFixture",h.ctx);
  assert.equal(h.ctx.watchAiCaptionLabel(),"ja · AI captions");h.ctx.captionFixture.task="translate";h.ctx.captionFixture.outputLanguage="en";
  assert.equal(h.ctx.watchAiCaptionLabel(),"en · AI translation");
});

test("a completed text job does not change subtitle selection until explicit Use",async()=>{
  const h=harness(),state=useState(h);h.ctx.respond=()=>response({version:1,job_id:JOB,state:"succeeded",phase:"succeeded",retryable:false,progress:{completed:1,total:1},result:translationResult()});
  await h.ctx.textTranslationPoll(state);assert.deepEqual(h.selected,[]);assert.equal(h.ctx.PLAYER.curSub,-1);
});

test("explicit Use resolves the stable downloaded caption ID to its current track ordinal",async()=>{
  const h=harness(),state=useState(h);h.ctx.respond=url=>url.includes("decision")?response(decision()):response(sourceOptions());
  await h.ctx.textTranslationUse();assert.deepEqual(h.selected,[7]);assert.equal(h.ctx.PLAYER.curSub,7);assert.equal(h.calls.length,3);
  assert.deepEqual(h.calls.map(call=>call.url),[`/api/v1/files/${FILE}/subtitle-text-translation/options`,`/api/v1/files/${FILE}/decision?force=auto`,`/api/v1/files/${FILE}/subtitle-text-translation/options`]);
  Object.assign(h.ctx.PLAYER,{source:{},method:"direct_play",audio:[],aoffset:0,subs:decision().subtitles});
  h.ctx.pbTotalSec=()=>60;h.ctx.pbShownSec=()=>20;h.ctx.buildLabel=()=>"fixture";h.ctx.playbackOwnsAttachedMedia=()=>false;h.ctx.playerEnhancementRow=()=>null;
  const telemetry=h.ctx.playbackStatsTelemetry();assert.match(telemetry.subtitles,/Translated English/);assert.equal(telemetry.subtitles_note,"Drawn by this browser");
});

test("Use refuses a changed artifact at the same ordinal",async()=>{
  const h=harness(),state=useState(h);h.ctx.respond=url=>url.includes("decision")?response(decision()):response({...sourceOptions(),subtitles:[{index:7,language:"en",text_eligible:true,downloaded_subtitle_id:"d".repeat(64)}]});
  await h.ctx.textTranslationUse();assert.deepEqual(h.selected,[]);assert.equal(h.ctx.PLAYER.curSub,-1);assert.equal(state.job.state,"succeeded");
});

test("auth and subtitle-selection changes fence late Use responses",async()=>{
  {
    const h=harness(),state=useState(h);let finish;h.ctx.respond=()=>new Promise(resolve=>finish=resolve);const use=h.ctx.textTranslationUse();await settle();h.ctx.AUTH_GENERATION++;finish(response(decision()));await use;assert.deepEqual(h.selected,[]);assert.equal(h.ctx.PLAYER.curSub,-1);assert.equal(state.using,false);
  }
  {
    const h=harness(),state=useState(h);let finish;h.ctx.respond=url=>url.includes("decision")?response(decision()):new Promise(resolve=>finish=resolve);const use=h.ctx.textTranslationUse();await settle();h.fields["[data-text-language]"].value="de";finish(response(sourceOptions()));await use;assert.deepEqual(h.selected,[]);assert.equal(h.ctx.PLAYER.curSub,-1);assert.equal(state.using,false);
  }
  {
    const h=harness(),state=useState(h);let finish;h.ctx.respond=()=>new Promise(resolve=>finish=resolve);const use=h.ctx.textTranslationUse();await settle();h.ctx.PLAYER.fileId="42";finish(response(decision()));await use;assert.deepEqual(h.selected,[]);assert.equal(h.ctx.PLAYER.curSub,-1);assert.equal(state.using,false);
  }
});

test("PGS honors the presented frame when currentTime lags and discards expired images",async()=>{
  const {ctx}=harness();
  const video=ctx.document.getElementById("video"),host=element(),canvas=element();
  const box=()=>({left:0,top:0,width:160,height:90});
  Object.assign(video,{parentElement:host,videoWidth:160,videoHeight:90,readyState:4,currentTime:5.9,getBoundingClientRect:box});
  host.getBoundingClientRect=box;
  let frame,draws=0,closed=0,decodes=0,finish;
  Object.assign(canvas,{style:{},remove(){},getContext:()=>({clearRect(){},drawImage(){draws++;}})});
  ctx.document.createElement=()=>canvas;
  const generation="a".repeat(64),image="overlay/"+generation+"/objects/"+"b".repeat(64)+".png";
  const cue=start=>({start_ms:start,end_ms:start+1000,canvas_width:160,canvas_height:90,
    objects:[{image,x:1,y:2,width:20,height:10}]});
  const manifest={schema:1,kind:"pgs",timebase:"source_ms",track_index:2,file_id:Number(FILE),generation,cues:[cue(6000),cue(8000)]};
  Object.assign(ctx,{
    ResizeObserver:class{observe(){} disconnect(){}},
    pgsOverlaySupported:()=>true,requestPlaybackVideoFrame:(_,callback)=>{frame=callback;return 1;},
    cancelPlaybackVideoFrame(){},raisePlaybackSurface(){assert.fail("unexpected PGS failure");},
    api:async url=>url.split("?")[0].endsWith(".json")?{status:200,json:async()=>manifest}:{blob:async()=>({})},
    createImageBitmap:()=>new Promise(resolve=>{decodes++;finish=()=>resolve({close(){closed++;}});}),
  });
  ctx.PLAYER.curSub=2;
  ctx.attachPgsOverlay(video,ctx.PLAYER,2);
  await settle();
  video.currentTime=5.983;
  frame(0,{mediaTime:6});
  await settle();
  video.dispatchEvent(new Event("timeupdate"));
  finish();
  await settle();
  assert.equal(draws,1,"the presented 6 s frame owns the cue even before currentTime catches up");
  assert.equal(canvas.hidden,false);
  video.currentTime=6.983;
  frame(0,{mediaTime:7});
  video.dispatchEvent(new Event("timeupdate"));
  await settle();
  assert.equal(decodes,1,"a lagging timeupdate cannot reopen the cue after its final frame");
  assert.equal(canvas.hidden,true);
  video.currentTime=8;
  frame(0,{mediaTime:8});
  await settle();
  video.currentTime=9;
  finish();
  await settle();
  assert.equal(draws,1,"a PNG decoded at the exclusive end must not paint");
  assert.equal(closed,2);
  video.seeking=true;
  video.dispatchEvent(new Event("seeking"));
  video.currentTime=6.5;
  video.seeking=false;
  video.dispatchEvent(new Event("seeked"));
  await settle();
  assert.equal(decodes,3,"seek completion can select a new cue before another frame arrives");
  finish();
  await settle();
  assert.equal(draws,2);
  ctx.PLAYER._pgsOverlayCleanup();
});

test("a remembered saved caption is not handed to hls.js under its rendition's name",async()=>{
  for(const engine of [{subtitleTrack:0},null]){
    const {ctx}=harness(),player=ctx.PLAYER,video=ctx.document.getElementById("video"),added=[];
    // The stream's own rendition is this very track, with the same name.
    player.subs=[{index:0,source:"downloaded",text:true,native:true,ai:true,language:"en",title:"English",downloaded_subtitle_id:CAPTION}];
    Object.assign(player,{curSub:0,offset:0,captionIntentSerial:1,sessionId:SESSION,hls:engine,preplay:{subtitle:0,subtitleTrackId:CAPTION}});
    video.appendChild=node=>{added.push(node);return node;};
    video.querySelectorAll=()=>[];video.textTracks=[];ctx.tok=url=>url;
    vm.runInContext(fs.readFileSync(path.join(WEB,"player/directed-change.js"),"utf8"),ctx);
    assert.equal(ctx.nativeHlsSubtitleOrdinal(player,0),-1);
    await ctx.attachPlaybackSubtitle(video,player,0);
    assert.equal(added.length,1);
    assert.match(added[0].src,/subs\/stored\.vtt\?track_id=/);
    assert.equal(added[0].srclang,"en");
    if(engine){assert.ok(!added[0].label);assert.equal(engine.subtitleTrack,-1);}
    else assert.ok(added[0].label);
  }
});

test("a saved caption re-timed after a seek leaves hls.js no default rendition to show beside it",async()=>{
  const {ctx}=harness(),player=ctx.PLAYER,video=ctx.document.getElementById("video"),picks=[];
  player.subs=[{index:0,source:"downloaded",text:true,native:true,ai:true,language:"en",title:"English",downloaded_subtitle_id:CAPTION}];
  // hls.js picks a default rendition once its manifest arrives, unless a
  // choice was made before then. An unchanged -1 is still a choice.
  const engine={get subtitleTrack(){return -1;},set subtitleTrack(track){picks.push(track);}};
  Object.assign(player,{curSub:0,offset:10,captionIntentSerial:1,sessionId:SESSION,hls:engine,preplay:{subtitle:0,subtitleTrackId:CAPTION}});
  video.querySelectorAll=()=>[];video.textTracks=[];ctx.tok=url=>url;
  video.addTextTrack=()=>({mode:"disabled",cues:[],addCue(cue){this.cues.push(cue);},removeCue(cue){this.cues.splice(this.cues.indexOf(cue),1);}});
  ctx.window.VTTCue=class{constructor(startTime,endTime,text){Object.assign(this,{startTime,endTime,text});}};
  ctx.fetch=async()=>{assert.deepEqual(picks,[-1],"chosen before anything is awaited");return new Response("WEBVTT\n\n00:00:12.000 --> 00:00:14.000\nHello\n");};
  vm.runInContext(fs.readFileSync(path.join(WEB,"player/directed-change.js"),"utf8"),ctx);
  await ctx.attachPlaybackSubtitle(video,player,0);
  assert.deepEqual(picks,[-1]);
  assert.equal(video._vsubs.mode,"showing");assert.equal(video._vsubs.cues.length,1);assert.equal(video._vsubs.cues[0].startTime,2);
});

function externalTimingHarness(){
  const {ctx}=harness(),player=ctx.PLAYER,video=ctx.document.getElementById("video");
  const track={index:2,source:"downloaded",downloaded_subtitle_id:"provider:71",native:true};
  player.subs=[track];player.curSub=2;player.offset=10;player.captionIntentSerial=1;
  const vtt="WEBVTT\n\nfirst\n00:00:05.000 --> 00:00:06.000\nOpening\n\nsecond\n00:00:20.000 --> 00:00:23.000 align:start\nStay --> here\n";
  vm.runInContext(fs.readFileSync(path.join(WEB,"core/diagnostics-hash.js"),"utf8"),ctx);
  const vtt_sha256=require("node:crypto").createHash("sha256").update(vtt).digest("hex");
  const fit={track_id:"provider:71",audio_index:0,vtt_sha256,rate:1.04,offset_ms:1500,confidence:0.91};
  const notices=[];
  ctx.api=async url=>{
    assert.match(url,/subtitles\/2\/timing\?track_id=provider%3A71&sync_audio_index=0&original_dialogue=true$/);
    return fit;
  };
  ctx.fetch=async url=>{
    assert.match(url,/subs\/stored\.vtt\?track_id=provider%3A71/);
    return new Response(vtt);
  };
  ctx.tok=x=>x;ctx.toast=message=>notices.push(message);ctx.closeMenu=()=>{};
  ctx.nativeHlsSubtitleOrdinal=p=>p.preplay?.subtitleTrackId===track.downloaded_subtitle_id?-1:0;
  video.textTracks=[];
  video.addTextTrack=()=>{
    const t={mode:"disabled",cues:[],addCue(cue){this.cues.push(cue);},removeCue(cue){this.cues.splice(this.cues.indexOf(cue),1);}};
    video.textTracks.push(t);return t;
  };
  // This VM has no HTMLTrackElement. Chromium covers actual parsing and placement.
  ctx.window.VTTCue=class{
    constructor(startTime,endTime,text){Object.assign(this,{startTime,endTime,text});}
    get start(){return this.startTime;}
    get end(){return this.endTime;}
  };
  ctx.externalTimingCues=async text=>ctx.vttParse(text).map(c=>new ctx.window.VTTCue(c.start,c.end,c.text));
  return {ctx,player,video,fit,track,notices,vtt};
}

test("external speech timing scales both endpoints before seek offset and keeps manual trim on undo",async()=>{
  const {ctx,player,video}=externalTimingHarness();
  assert.match(ctx.captionActionsMenu(),/Match speech/);
  await ctx.changeExternalTiming("match");
  const cues=video._vsubs.cues;
  assert.equal(cues.length,1);
  assert.ok(Math.abs(cues[0].start-12.3)<1e-6);
  assert.ok(Math.abs(cues[0].end-15.42)<1e-6);
  assert.match(ctx.externalTimingMenu(player),/91% matched/);
  await ctx.changeExternalTiming(-250);
  assert.ok(Math.abs(cues[0].start-12.05)<1e-6);
  await ctx.changeExternalTiming("undo");
  assert.equal(cues[0].start,9.75);
  player.offset=2;
  await ctx.attachPlaybackSubtitle(video,player,2);
  assert.equal(cues[0].start,2.75);
  await ctx.changeExternalTiming("reset");
  assert.equal(cues[0].start,3);
  assert.equal(player.preplay.subtitleTiming,undefined);
  assert.equal(video.textTracks.length,1);
});

test("late or refused speech previews leave the current selection and manual trim untouched",async()=>{
  for(const switchOwner of [
    h=>h.player.curSub=-1,h=>h.player.mediaAttachment={},h=>h.player.captionIntentSerial++,
    h=>h.ctx.AUTH_GENERATION++,h=>h.player.mediaAttachment.audioOrdinal=1,h=>h.ctx.PLAYER=null,
    h=>h.player.subs=[],h=>h.fit.confidence=0.4,h=>h.fit.rate=Infinity,h=>h.fit.track_id="provider:88"
  ]){
    const h=externalTimingHarness();
    await h.ctx.changeExternalTiming(250);
    const prior=h.player.preplay.subtitleTiming;
    const pending=h.ctx.changeExternalTiming("match");
    switchOwner(h);
    await pending;
    assert.equal(h.player.preplay.subtitleTiming,prior);
    assert.equal(h.video._vsubs.cues[0].start,10.25);
  }
});

test("manual timing supersedes an outstanding match and survives a failed fetch",async()=>{
  const {ctx,player,fit,video}=externalTimingHarness();
  let reply;
  ctx.api=()=>new Promise(resolve=>{reply=resolve;});
  const pending=ctx.changeExternalTiming("match");
  await ctx.changeExternalTiming(250);
  reply(fit);await pending;
  ctx.fetch=async()=>new Response("",{status:404});
  await ctx.changeExternalTiming(-250);
  assert.equal(video._vsubs.cues[0].start,10.25);
  assert.equal(player.preplay.subtitleTiming.delayMs,250);
});

test("replacing the contents of a provider track invalidates its speech fit",async()=>{
  const {ctx,player,video,vtt}=externalTimingHarness();
  await ctx.changeExternalTiming("match");
  assert.ok(player.preplay.subtitleTiming.match);
  ctx.fetch=async()=>new Response(vtt.replace("Stay","Replacement"));
  await ctx.attachPlaybackSubtitle(video,player,2);
  assert.equal(player.preplay.subtitleTiming,undefined);
  assert.equal(video._vsubs.cues[0].start,10);
  await ctx.changeExternalTiming("match");
  assert.equal(player.preplay.subtitleTiming,undefined);
});

test("confirmed hls.js and native audio changes restore original subtitles during a delayed reattach",async()=>{
  for(const native of [false,true])for(const reattaching of [false,true]){
    const {ctx,player,video,vtt}=externalTimingHarness();
    player.audio.push({index:5});player.mediaAttachment.audioOrdinal=0;
    ctx.aiCaptionRetirePlayback=ctx.translationRetire=ctx.renderPlayerInfo=()=>{};
    await ctx.changeExternalTiming("match");
    assert.ok(Math.abs(video._vsubs.cues[0].start-12.3)<1e-6);
    let release;
    ctx.fetch=()=>new Promise(resolve=>{release=resolve;});
    const pending=reattaching?ctx.attachPlaybackSubtitle(video,player,2):null;
    if(native){
      const source=fs.readFileSync(path.join(WEB,"player/player.js"),"utf8");
      vm.runInContext(source.slice(source.indexOf("function nativeRenditionForTrack("),source.indexOf("function selectNativeAudio(")),ctx);
      ctx.nativeHlsSourceOwner=()=>({current:()=>true});
      video.audioTracks=Object.assign([{id:"a0",enabled:false},{id:"a5",enabled:true}],{addEventListener(){}});
      ctx.observeNativeAudio(video,player,{native:{audioRenditions:[{stable:"a0"},{stable:"a5"}]}});
    }else{
      player.hls={audioTracks:[{},{}]};
      player.requestedAudio={index:1,track:1,hls:player.hls};
      ctx.splitAudioSwitched(player,player.hls,1);
    }
    await settle();
    assert.equal(player.mediaAttachment.audioOrdinal,5);
    assert.equal(player.preplay.subtitleTiming,undefined);
    assert.equal(video._vsubs.mode,"showing");
    assert.equal(video._vsubs.cues[0].start,10);
    if(pending){release(new Response(vtt));await pending;}
    assert.equal(video._vsubs.cues[0].start,10);
  }
});

test("an ordinal change in place during fetch cannot reapply the old speech fit",async()=>{
  const {ctx,player,video,vtt}=externalTimingHarness();
  await ctx.changeExternalTiming("match");
  let release;
  ctx.fetch=()=>new Promise(resolve=>{release=resolve;});
  const pending=ctx.attachPlaybackSubtitle(video,player,2);
  player.mediaAttachment.audioOrdinal=1;
  release(new Response(vtt));await pending;await settle();
  assert.equal(player.preplay.subtitleTiming,undefined);
  assert.equal(video._vsubs.cues[0].start,10);
});

test("only a completed producer retains its own final encode speed", () => {
  const {ctx} = harness();
  Object.assign(ctx, {pbTotalSec:()=>60, pbShownSec:()=>20, buildLabel:()=>"fixture", objectAudioName:()=>null,
    playbackOwnsAttachedMedia:()=>false, playerEnhancementRow:()=>null});
  const p = ctx.PLAYER;
  p.sessionId = "first";
  p.mediaAttachment = {};
  p.health = {recent_speed:3.2, producer_state:"running"};
  assert.equal(ctx.playbackStatsTelemetry().encode_speed, "3.20×");
  p.health = {recent_speed:3.2, producer_state:"complete"};
  assert.equal(ctx.playbackStatsTelemetry().encode_speed, "3.20× · final");
  p.health = {producer_state:"complete"};
  assert.equal(ctx.playbackStatsTelemetry().encode_speed, "3.20× · final");
  p.sessionId = "next";
  assert.equal(ctx.playbackStatsTelemetry().encode_speed, null);
  p.sessionId = "first";
  p.mediaAttachment = {};
  assert.equal(ctx.playbackStatsTelemetry().encode_speed, null);
});
