'use strict';
const {test}=require('node:test'),assert=require('node:assert/strict'),vm=require('node:vm'),fs=require('node:fs');
const {shellSource}=require('./shell-source.js');
const ui=shellSource().bodyScript;
function source(name){const at=ui.indexOf(`function ${name}(`);assert.ok(at>=0,name);return ui.slice(at,ui.indexOf('\n}',at)+2);}
class Events{
  constructor(){this.events=new Map();}
  addEventListener(type,fn){if(!this.events.has(type))this.events.set(type,new Set());this.events.get(type).add(fn);}
  removeEventListener(type,fn){this.events.get(type)?.delete(fn);}
  emit(type){for(const fn of [...(this.events.get(type)||[])])fn({type});}
}
function library({mse=true,mms=true}={}){
  class Standard extends Events{constructor(){super();this.readyState='open';this.sourceBuffers=[];}static isTypeSupported(){return true;}endOfStream(){} }
  class Managed extends Standard{static isTypeSupported(){return false;}}
  const world={URL:{createObjectURL:()=> 'blob:fixture',revokeObjectURL(){}},navigator:{userAgent:'fixture'},
    MediaSource:mse?Standard:undefined,ManagedMediaSource:mms?Managed:undefined};
  const c=vm.createContext({self:world,window:world,navigator:world.navigator,exports:{},module:{exports:{}},
    console,performance,setTimeout,clearTimeout,setInterval,clearInterval,URL:world.URL});
  vm.runInContext(fs.readFileSync('crates/plurxd/src/web/hls.min.js','utf8'),c);
  return {Hls:c.module.exports,Standard,Managed,world,c};
}
function media(){const v=new Events();Object.assign(v,{seeking:false,src:'',currentTime:0,readyState:4,paused:true,
  removeAttribute(){},getAttribute(){return null;},querySelectorAll(){return [];},appendChild(){},load(){}});return v;}
// The vendored file is the only authority on which hls.js ships. The notices
// are a redistribution claim about it, and "the bundled <version>" in shipped
// prose is a claim too; 1.6.16 -> 1.6.19 moved the file and none of them.
test('every statement of the bundled hls.js version is the vendored one',()=>{
  const {Hls}=library();const version=Hls.version;
  assert.match(version,/^\d+\.\d+\.\d+$/);
  const notices=fs.readFileSync('THIRD-PARTY-NOTICES.md','utf8');
  const row=notices.split('\n').find(line=>line.startsWith('| [hls.js]('));
  assert.ok(row,'THIRD-PARTY-NOTICES.md lists hls.js');
  assert.equal(row.split('|')[2].trim(),version,'the notices row names the vendored hls.js version');
  const stated=new Map();
  const web='crates/plurxd/src/web';
  const files=['THIRD-PARTY-NOTICES.md','crates/plurxd-http/src/http/developer.rs','scripts/subtitle-readiness-browser-check']
    .concat(fs.readdirSync(web,{recursive:true}).filter(f=>f.endsWith('.js')&&!f.endsWith('hls.min.js')).map(f=>`${web}/${f}`));
  for(const file of files){
    const text=fs.readFileSync(file,'utf8').replace(/\s+/g,' ');
    for(const m of text.matchAll(/(?:bundled(?: hls\.js)?|minifier\. hls\.js) (\d+\.\d+\.\d+)/g))
      if(m[1]!==version)stated.set(file,m[1]);
  }
  assert.deepEqual([...stated],[],`these call a version other than ${version} the bundled hls.js`);
});
test('bundled MMS resumes seeking and fences late endstreaming per attachment',()=>{
  const {Hls}=library({mse:false});assert.equal(Hls.version,'1.6.19');
  const incumbent=new Hls({enableWorker:false,preferManagedMediaSource:false});
  const successor=new Hls({enableWorker:false,preferManagedMediaSource:false});
  const a=media(),b=media();
  // Execute the real bundled controller, including its attached media listener.
  incumbent.bufferController.onMediaAttaching('',{media:a});
  successor.bufferController.onMediaAttaching('',{media:b});
  a.emit('seeking');incumbent.bufferController._onEndStreaming();
  assert.equal(incumbent.bufferingEnabled,false,'ordinary endstreaming suspends buffering');
  a.seeking=true;a.emit('seeking');assert.equal(incumbent.bufferingEnabled,true);
  incumbent.bufferController._onEndStreaming();assert.equal(incumbent.bufferingEnabled,true,'late endstreaming cannot stop target loading');
  incumbent.bufferController.onMediaDetaching('',{});
  assert.equal(a.events.get('seeking').size,0);
  successor.pauseBuffering();b.seeking=true;b.emit('seeking');assert.equal(successor.bufferingEnabled,true,'retirement leaves the spare listener owned');
  successor.bufferController.onMediaDetaching('',{});assert.equal(b.events.get('seeking').size,0);
  incumbent.destroy();successor.destroy();
});
test('codec probe and main prepared Live TV constructors agree on MSE first and MMS fallback',()=>{
  for(const mse of [true,false]){
    const {Hls,Standard,Managed,world,c}=library({mse});
    c.MSE_VIDEO={h264:['avc1.64001f']};c.MSE_AUDIO={aac:'mp4a.40.2'};c.mseCodecKey=()=> 'h264';
    vm.runInContext(source('mseCanTake'),c);
    assert.equal(c.mseCanTake('h264','aac',8),mse,'probe follows the class with different codec support');
    const hls=new Hls({enableWorker:false,preferManagedMediaSource:false});
    assert.equal(hls.bufferController.appendSource,!mse);
    if(mse) assert.equal(Hls.getMediaSource(),Managed,'static helper remains the MMS-first trap');
    hls.destroy();assert.equal(world.MediaSource,mse?Standard:undefined);
  }
  for(const file of ['player/player.js','player/prepared-replacement.js','pages/live-tv-controls.js'])
    assert.match(fs.readFileSync(`crates/plurxd/src/web/${file}`,'utf8'),/new Hls\(\{preferManagedMediaSource:false,/);
});
test('forward and backward execution reset progress and reject assigned clocks and old frames',()=>{
  for(const target of [1030,970]){
    const v={currentTime:1000,seeking:false,paused:false,ended:false,readyState:4,playbackRate:1};
    const pending={sequence:1,targetMs:target*1000,executed:false,frameFloor:380};
    const p={source:{video_codec:"h264"},started:true,wantsPlayback:true,controlSeek:pending,controlHasFrameCallbacks:true,controlPresentedFrames:380};
    const c=vm.createContext({PLAYER:p,performance:{now:()=>c.now},now:0,document:{hidden:false,getElementById:()=>v},
      PlaybackPolicy:require("../../crates/plurxd/src/web/playback-policy.js"),PERSISTENT_STALL_MS:8000,playbackSurfaceStep(){},playbackSurfaceGeneration:()=>1,playbackOwnsAttachedMedia:()=>true,
      samplePreparedSwitchFrames(){},streamHasVideo:()=>true,watchPlaybackSeekTelemetry(){},completeHlsStartup(){},
      finishPlaybackSeekTelemetry(){},endWait(){},clearStall(){},finishStallRecovery(){},playbackSeekBufferCovers:()=>false,
      bufferRunway:()=>0,persistentWait(){throw Error('generic recovery cannot own missing target');},notifyPlaybackControl(){}});
    for(const name of ['markPlaybackControlSeekExecuted','samplePlaybackPresentationClock','settlePlaybackControlSeek','playbackProgressTick'])vm.runInContext(source(name),c);
    c.playbackProgressTick(v,p);p.controlPresentedFrames=392;v.currentTime=1000.5;c.now=500;c.playbackProgressTick(v,p);
    p.controlPresentedFrames=398;c.now=750;c.markPlaybackControlSeekExecuted(p,target,v);
    pending.localVodSeek=true;pending.localVodSeekFallbackPending=true;pending.localVodSeekCleanup=()=>{pending.localVodSeekFallbackPending=false;};
    v.currentTime=target;v.seeking=true;c.now=1000;c.playbackProgressTick(v,p);
    assert.equal(pending.frameFloor,398);assert.notEqual(pending.localVodPresented,true);assert.equal(pending.localVodSeekFallbackPending,true);
    assert.equal(c.settlePlaybackControlSeek(v,p,target,399),false,'unidentified callback evidence is rejected');
    const observation={epoch:p.controlPresentationEpoch,attachment:p.mediaAttachment,intent:1};
    assert.equal(c.settlePlaybackControlSeek(v,p,1000.75,399,observation),false,'late old timeline frame cannot complete');
    assert.equal(c.settlePlaybackControlSeek(v,p,target,400,observation),false,'frame before seeked is retained');
    v.seeking=false;assert.equal(c.settlePlaybackControlSeek(v,p),true);assert.equal(p.controlSeek,null);
  }
});
test('paused native seek preserves pre-seeked landing proof and fences canceled intent',()=>{
  const p={controlPresentationEpoch:0,mediaAttachment:{id:1},controlSeek:{sequence:1}},v=media(),callbacks=[],cancelled=[],delivered=[];
  v.paused=true;v.readyState=2;
  v.requestVideoFrameCallback=fn=>{callbacks.push(fn);return callbacks.length;};
  v.cancelVideoFrameCallback=id=>cancelled.push(id);
  const c=vm.createContext({PLAYER:p,performance});
  vm.runInContext(fs.readFileSync('crates/plurxd/src/web/player/video-frames.js','utf8'),c);
  vm.runInContext(source('queuePlaybackFrame'),c);
  c.queuePlaybackFrame(v,p,(_now,meta,epoch,identity)=>delivered.push({time:meta.mediaTime,epoch,identity}));
  p.controlPresentationEpoch=1;p.controlSeek={sequence:2};p.controlFrameRearm();
  v.seeking=true;v.emit('seeking');v.emit('loadeddata');
  assert.equal(callbacks.length,3,'current paused data can observe its one landing before seeked');
  callbacks[0](1,{mediaTime:10});callbacks[1](1,{mediaTime:10});
  assert.equal(delivered.length,0,'old registration cannot prove the successor seek');
  callbacks[2](2,{mediaTime:60});
  assert.equal(delivered.length,1);assert.equal(delivered[0].epoch,1);assert.equal(delivered[0].identity.intent,2);
  v.seeking=false;v.emit('seeked');
  assert.equal(callbacks.length,3,'a delivered one-shot landing does not register another native request');
});
test('two presented frames after playback starts are the first presentation proof, without waiting for the timer',()=>{
  const v={currentTime:0,seeking:false,paused:false,ended:false,readyState:4,playbackRate:1};
  const p={source:{video_codec:"h264"},started:true,wantsPlayback:true,controlSeek:null,controlHasFrameCallbacks:true,
    controlPresentedFrames:0,mediaAttachment:{id:1},waitAt:null};
  const steps=[];let startups=0;
  const c=vm.createContext({PLAYER:p,performance:{now:()=>c.now},now:1000,document:{hidden:false,getElementById:()=>v},
    PlaybackPolicy:require("../../crates/plurxd/src/web/playback-policy.js"),PERSISTENT_STALL_MS:8000,
    playbackSurfaceStep(event){steps.push(event);},playbackSurfaceGeneration:()=>1,playbackOwnsAttachedMedia:()=>true,
    samplePreparedSwitchFrames(){},streamHasVideo:()=>true,completeHlsStartup(){startups++;},clientLog(){},playbackContext:()=>({}),
    endWait(){},clearStall(){},finishStallRecovery(){},bufferRunway:()=>0,persistentWait(){throw Error('no stall here');},notifyPlaybackControl(){}});
  for(const name of ['samplePlaybackPresentationClock','settlePlaybackControlSeek','playbackProgressTick','sampleStartupPresentation'])vm.runInContext(source(name),c);
  for(const name of ['STARTUP_EVIDENCE_WINDOW_MS','PLAYBACK_SAMPLING_PERIOD_MS'])
    vm.runInContext(ui.match(new RegExp(`\\nconst ${name}=[^;]*;`))[0],c);
  const frame=(media,wall)=>{c.now=wall;v.currentTime=media;p.controlPresentedFrames++;c.sampleStartupPresentation(v,p);};
  const presenting=()=>steps.filter(step=>step.presenting===true).length;
  frame(0.042,1000);
  assert.equal(presenting(),0,'one frame is a baseline, not movement');
  assert.equal(startups,0);
  frame(0.084,1042);
  assert.equal(presenting(),1,'the clock and the frame count both advanced between two samples');
  assert.equal(startups,1,'HLS startup completes 42 ms after the first sample, not on a later half-second tick');
  assert.ok(steps.every(step=>!step.tick&&step.presenting!==false),
    'a frame sample records the proof and nothing else: it neither ages the presenter nor reports absence');
  // The half-second timer lands 26 ms later, before the next frame exists.
  c.now=1068;c.playbackProgressTick(v,p);
  assert.equal(steps.filter(step=>step.presenting===false).length,0,
    'a timer tick inside one sampling period of the frame proof is not evidence that presentation stopped');
  frame(0.126,1084);
  assert.equal(presenting(),1,'after the proof the frames stop driving the tick');
  // The timer samples that third frame, then a full period passes with no new
  // frame and no clock movement: its verdict stands.
  c.now=1600;c.playbackProgressTick(v,p);
  assert.equal(presenting(),2);
  c.now=2100;c.playbackProgressTick(v,p);
  assert.equal(steps.filter(step=>step.presenting===false).length,1,
    'the exemption ends with the sampling period');
});
test('the tick\'s sampling period is the interval the sampling timers run at',()=>{
  const period=Number(ui.match(/\nconst PLAYBACK_SAMPLING_PERIOD_MS=(\d+);/)[1]);
  const timers=[...ui.matchAll(/setInterval\(\(\)=>playbackSamplingTick\(v,p\),(\d+)\)/g)].map(match=>Number(match[1]));
  assert.ok(timers.length>=2,'both sampling timers are present');
  assert.ok(timers.every(interval=>interval===period),'a timer that moves must move the period with it');
});

test('silent native callbacks with independent progress are unavailable observations, not proof or a freeze',()=>{
  let decoded=0,recoveries=0;const logs=[],surfaces=[];
  const v={currentTime:0,seeking:false,paused:false,ended:false,readyState:4,playbackRate:1,
    getVideoPlaybackQuality:()=>({totalVideoFrames:decoded})};
  const p={source:{video_codec:"h264"},started:true,wantsPlayback:true,controlSeek:null,
    hlsStartup:{transport:"native",state:"presenting"},controlHasFrameCallbacks:true,
    controlPresentedFrames:0,mediaAttachment:{id:1},waitAt:null};
  const c=vm.createContext({PLAYER:p,performance:{now:()=>c.now},now:0,document:{hidden:false,getElementById:()=>v},
    PlaybackPolicy:require("../../crates/plurxd/src/web/playback-policy.js"),PERSISTENT_STALL_MS:8000,
    PLAYBACK_SAMPLING_PERIOD_MS:500,playbackSurfaceStep:event=>surfaces.push(event),playbackSurfaceGeneration:()=>1,
    playbackOwnsAttachedMedia:()=>true,samplePreparedSwitchFrames(){},streamHasVideo:()=>true,
    completeHlsStartup(){throw Error('counters cannot complete startup');},clientLog:row=>logs.push(row),playbackContext:()=>({}),
    endWait(){p.waitAt=null;},clearStall(){},finishStallRecovery(){},bufferRunway:()=>50,
    persistentWait(){recoveries++;return Promise.resolve();},notifyPlaybackControl(){}});
  for(const name of ['samplePlaybackPresentationClock','settlePlaybackControlSeek','playbackProgressTick'])vm.runInContext(source(name),c);
  c.describePlaybackVideoFrameRequest=()=>'request=9000ms';
  for(let i=0;i<=22;i++){c.now=i*500;v.currentTime=i*.5;decoded=i*12;c.playbackProgressTick(v,p);}
  assert.equal(p.controlFrameObservation.unavailable,true);
  assert.equal(logs.filter(row=>row.detail==='observation_unavailable').length,1);
  assert.equal(recoveries,0,'moving independent counters do not authorize destructive freeze recovery');
  assert.equal(surfaces.filter(row=>row.presenting===true).length,0,'independent counters are never presentation proof');
  // A real subsequent freeze remains bounded from the last independent advance.
  for(let i=23;i<=40;i++){c.now=i*500;c.playbackProgressTick(v,p);}
  assert.equal(recoveries,1);
});

require('./video-frames.test.js');
