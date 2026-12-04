"use strict";
const test=require("node:test"),assert=require("node:assert/strict");
const fs=require("node:fs"),path=require("node:path"),vm=require("node:vm");
const webPlayer=path.join(__dirname,"../../crates/plurxd/src/web/player");
const frameSource=fs.readFileSync(path.join(webPlayer,"video-frames.js"),"utf8");
const source=fs.readFileSync(path.join(webPlayer,"prepared-replacement.js"),"utf8");
function harness({origin=600000,rate=1,voluntary=true}={}){
  let now=0,next=0,attached=true;
  const timers=new Map(),exposed=[],failed=[],pairs=[],logs=[],declines=[];
  const element=()=>Object.assign(new EventTarget(),{
    currentTime:17,playbackRate:rate,paused:false,seeking:false,readyState:4,
    buffered:{length:1,start:()=>0,end:()=>60},callbacks:new Map(),muted:true,
    requestVideoFrameCallback(fn){const id=++next;this.callbacks.set(id,fn);return id;},
    cancelVideoFrameCallback(id){this.callbacks.delete(id);},
    emit(name){this.dispatchEvent(new Event(name));}});
  const incumbent=element(),target=element();incumbent.muted=false;
  const state={sessionId:"target",mediaOriginMs:origin,bufferReadyAtMs:0};
  const player={prepared:state,offset:origin/1000,vod:false,wantsPlayback:true,
    directedChange:voluntary?{retainIncumbent:true}:null};
  const ctx=vm.createContext({PLAYER:player,document:{getElementById:id=>id==="video"?incumbent:target},
    performance:{now:()=>now},setTimeout(fn,ms){const id=++next;timers.set(id,{fn,at:now+ms});return id;},
    clearTimeout(id){timers.delete(id);},playbackOwnsAttachedMedia:()=>attached,
    streamHasVideo:()=>true,bufferRunway:()=>20,playbackContext:()=>({}),clientLog:row=>logs.push(row)});
  vm.runInContext(frameSource,ctx);
  vm.runInContext(source,ctx);
  ctx.failPreparedReplacement=(p,s,reason,explanation)=>{failed.push(reason);declines.push(explanation);p.prepared=null;};
  ctx.exposePreparedReplacement=(p,s,v,spare,filmMs)=>{exposed.push({p,s,v,spare,filmMs});};
  const skew=ctx.preparedFrameSkewSeconds;
  ctx.preparedFrameSkewSeconds=(...args)=>{const seconds=skew(...args);pairs.push(seconds);return seconds;};
  function frame(element,mediaTime,displayMs,presentedFrames,presentationTime=now){
    const entry=element.callbacks.entries().next().value;assert.ok(entry,"owned frame callback is armed");
    element.callbacks.delete(entry[0]);element.currentTime=mediaTime;entry[1](now,{mediaTime,expectedDisplayTime:displayMs,presentedFrames,presentationTime});
  }
  return {ctx,player,state,incumbent,target,timers,exposed,failed,pairs,logs,declines,
    start(){ctx.exposePreparedReplacementAtFrame(player,state,incumbent,target);},
    warm(){for(let i=0;i<4;i++){now=i*1000/24;frame(target,17.76775+i/24,86400+i*1000/24,213+i);}},
    targetFrame(time,display,count,submitted){frame(target,time,display,count,submitted);},
    incumbentFrame(time,display,count){frame(incumbent,time,display,count);},
    advance(ms){now+=ms;},
    deadline(){now=800;for(const [id,t] of [...timers])if(t.at<=now){timers.delete(id);t.fn();}},
    supersede(){player.prepared={sessionId:"new"};},detach(){attached=false;}};
}
test("prepared HDR handoff waits for a later aligned frame pair within its original budget",()=>{
  const h=harness();h.start();h.warm();
  h.incumbentFrame(17.976,86558.4,100);
  assert.ok(Math.abs(h.pairs.at(-1))>1/24,"the retained Air-shaped 49.7ms pair exceeds a 24fps frame");
  assert.equal(h.failed.length,0,"one unaligned callback does not terminate the 800ms rendezvous");
  assert.equal(h.exposed.length,0,"mismatch never exposes picture or changes audible ownership");
  assert.equal(h.incumbent.muted,false);assert.equal(h.target.muted,true);
  h.advance(34);h.targetFrame(17.93458,86558.4,217);
  assert.ok(Math.abs(h.pairs.at(-1))<=1/24,"the later successor callback supplies the aligned display pair");assert.equal(h.exposed.length,1);
  assert.equal(h.failed.length,0);assert.equal(h.timers.size,0);
  assert.equal(h.target.callbacks.size,0);assert.equal(h.incumbent.callbacks.size,0);
});
test("prepared handoff refuses sustained decoded drift at the unchanged deadline",()=>{
  const h=harness();h.start();h.warm();
  h.incumbentFrame(18.2,86525,100);
  assert.equal(h.failed.length,0);assert.equal(h.exposed.length,0);
  h.deadline();assert.equal(h.failed.length,1);assert.match(h.failed[0],/deadline/);
  assert.equal(h.exposed.length,0);assert.equal(h.incumbent.muted,false);
  assert.equal(h.target.callbacks.size,0);assert.equal(h.incumbent.callbacks.size,0);
});
// The Chrome replay reported 82ms of playhead drift. Reproduce that size
// as a controlled decoded-frame gap, with fresh callbacks on both sides.
test("prepared MSE handoff closes an 82ms decoded gap without a second seek",()=>{
  for(const lag of [0.082,-0.082]){
    const h=harness({voluntary:false});h.state.hls={};h.start();h.warm();
    h.incumbentFrame(17.89275+lag,86525,100);
    const correction=h.target.playbackRate;
    assert.equal(correction,lag>0?1.2:0.8);
    assert.equal(h.incumbent.playbackRate,1);
    assert.equal(h.exposed.length,0,"a rate change alone cannot expose the successor");
    for(let i=1;i<=7&&h.exposed.length===0;i++){
      const elapsed=i/(24*correction);
      h.advance(1000/(24*correction));
      h.incumbentFrame(17.89275+lag+elapsed,86525+1000*elapsed,100+i);
      if(h.exposed.length===0) h.targetFrame(17.89275+i/24,86525+1000*elapsed,216+i);
    }
    assert.equal(h.exposed.length,1);
    assert.ok(Math.abs(h.pairs.at(-1))<=1/24,"exposure still requires a fresh one-frame match");
    assert.equal(h.failed.length,0);
  }
});

test("prepared MSE handoff requires a fresh equal-rate frame pair after correction",()=>{
  const h=harness({voluntary:false});h.state.hls={};h.start();h.warm();
  h.incumbentFrame(17.97475,86525,100);
  assert.equal(h.target.playbackRate,1.2);
  h.advance(35);
  h.incumbentFrame(17.970,86560,101);
  h.targetFrame(17.93442,86560,217);
  assert.equal(h.target.playbackRate,1);
  assert.equal(h.exposed.length,0,"the corrected-rate pair cannot authorize the switch");
  h.advance(42);
  h.targetFrame(17.97609,86602,218,159);
  h.incumbentFrame(18.012,86602,102);
  assert.equal(h.exposed.length,0,"a late callback for a pre-restore frame cannot authorize the switch");
  h.targetFrame(18.01775,86643.67,219);
  assert.equal(h.exposed.length,1);
});

test("a current target with an invalid presented-frame count cannot reuse warm cadence",()=>{
  const h=harness({voluntary:false});h.start();h.warm();
  h.incumbentFrame(17.976,86558.4,100);
  h.advance(34);
  h.targetFrame(17.93458,86558.4,216);
  assert.equal(h.exposed.length,0,"an advancing PTS alone cannot prove this picture");
  h.deadline();
  assert.equal(h.failed.length,1);
});

test("a dropped successor picture does not enlarge the frame alignment tolerance",()=>{
  const h=harness({voluntary:false});h.state.hls={};h.start();h.warm();
  h.advance(42);
  h.targetFrame(17.976083,86567,217);
  h.incumbentFrame(18.038083,86567,100);
  assert.equal(h.exposed.length,0);
  assert.equal(h.target.playbackRate,1.2,"a 62ms gap still needs correction after a dropped picture");
});

test("prepared MSE handoff explains decoded alignment timeout with the measured frame gap",()=>{
  const h=harness({voluntary:false});h.state.hls={};h.start();h.warm();
  h.incumbentFrame(17.97475,86525,100);
  assert.equal(h.target.playbackRate,1.2);
  h.deadline();
  assert.equal(h.exposed.length,0);
  assert.match(h.failed[0],/deadline: phase=incumbent-frame .*frame_skew_ms=-82/);
  assert.equal(h.declines[0],"The browser timed out aligning the two videos. Their last compared frames were 82 ms apart.");
  assert.equal(h.incumbent.muted,false);
});

test("prepared handoff never settles a superseded frame rendezvous",()=>{
  const h=harness();h.start();h.warm();h.incumbentFrame(18.2,86525,100);
  const late=[...h.incumbent.callbacks.values()][0];h.supersede();late(0,{mediaTime:17.9,expectedDisplayTime:86525});
  h.deadline();assert.equal(h.exposed.length,0);assert.equal(h.failed.length,0);
});
test("prepared handoff retires on pause rather than waiting for alignment",()=>{
  const h=harness();h.start();h.warm();h.incumbentFrame(18.2,86525,100);
  h.incumbent.paused=true;h.incumbent.emit("pause");h.deadline();
  assert.equal(h.exposed.length,0);assert.equal(h.failed.length,1);assert.match(h.failed[0],/pressure before voluntary commit/);
});

test("prepared handoff rejects rate and buffer loss during a pending rendezvous",()=>{
  for(const lost of ["rate","buffer"]){
    const h=harness();h.start();h.warm();h.incumbentFrame(18.2,86525,100);
    if(lost==="rate")h.target.playbackRate=2;
    else h.target.buffered={length:0};
    h.incumbentFrame(17.9,86525,101);h.deadline();
    assert.equal(h.failed.length,1);assert.match(h.failed[0],/lost-alignment/);
    assert.equal(h.exposed.length,0);
  }
});
test("prepared handoff cannot use stale aligned frames to expose the target",()=>{
  const h=harness();h.start();h.warm();h.advance(51);
  h.incumbentFrame(17.9,86525,100);assert.equal(h.exposed.length,0);
  h.deadline();assert.equal(h.failed.length,1);assert.equal(h.exposed.length,0);
});
test("prepared frame rendezvous remains aligned across mapped origins and playback rates",()=>{
  const h=harness({origin:900000,rate:2});h.start();h.warm();
  h.incumbentFrame(18.2,86525,100);assert.equal(h.exposed.length,0);
  h.targetFrame(17.93458,86558.4,217);
  h.incumbentFrame(18.0,86591.8,101);
  assert.equal(h.exposed.length,1);assert.equal(h.exposed[0].filmMs,918000);
});

test("prepared successor callback cannot expose against an expired incumbent observation",()=>{
  const h=harness();h.start();h.warm();h.incumbentFrame(17.976,86558.4,100);
  h.advance(51);h.targetFrame(17.93458,86558.4,217);
  assert.equal(h.exposed.length,0);h.deadline();assert.equal(h.failed.length,1);
});
test("prepared successor callback rechecks viewer intent before exposing an aligned pair",()=>{
  const h=harness();h.start();h.warm();h.incumbentFrame(17.976,86558.4,100);
  h.player.wantsPlayback=false;h.targetFrame(17.93458,86558.4,217);
  assert.equal(h.exposed.length,0);assert.equal(h.failed.length,1);h.deadline();
  assert.equal(h.failed.length,1);
});

// Installed SDR trial: both clocks advance steadily, but the 83ms gap is
// inside the old 250ms coarse window and outside one 24fps decoded frame.
test("prepared SDR clock alignment seeks a two-frame gap before exposure",async()=>{
  const h=harness({origin:0});h.state.hls={}; // Installed MSE transport.
  h.player.hitches={fps:24000/1001};
  h.incumbent.currentTime=9.968;
  h.target.currentTime=9.884875;
  const seeks=[],proof=[];
  h.ctx.detachPreparedOverlapListeners=()=>{};
  h.ctx.exposePreparedReplacementAtFrame=()=>{proof.push(h.target.currentTime);return true;};
  h.ctx.preparedAlignSeek=async(spare,wanted)=>{
    seeks.push(wanted);spare.currentTime=wanted;
    // The incumbent keeps advancing while the corrective seek completes.
    h.incumbent.currentTime+=0.012;return true;
  };
  h.ctx.commitPreparedReplacement(h.player,h.state);
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(seeks.length,1,"83ms cannot skip alignment merely because it is below 250ms");
  assert.equal(proof.length,1,"only the corrected clock proceeds to decoded-frame proof");
  assert.ok(Math.abs(proof[0]-h.incumbent.currentTime)<1001/24000);
  assert.equal(h.incumbent.muted,false);assert.equal(h.target.muted,true);
});

test("prepared SDR clock alignment retries when the first seek still trails by more than a frame",async()=>{
  const h=harness({origin:0});h.state.hls={};h.player.hitches={fps:24};
  h.incumbent.currentTime=9.968;h.target.currentTime=9.884875;
  const seeks=[],proof=[];
  h.ctx.detachPreparedOverlapListeners=()=>{};
  h.ctx.exposePreparedReplacementAtFrame=()=>{proof.push(h.target.currentTime);return true;};
  h.ctx.preparedAlignSeek=async(spare,wanted)=>{
    seeks.push(wanted);spare.currentTime=wanted;
    h.incumbent.currentTime+=seeks.length===1?0.060:0.012;return true;
  };
  h.ctx.commitPreparedReplacement(h.player,h.state);
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(seeks.length,2,"60ms after a seek still exceeds one24fps frame");
  assert.equal(proof.length,1);assert.equal(proof[0],seeks[1]);
  assert.equal(h.failed.length,0);assert.equal(h.incumbent.muted,false);
});

// D1 seam fix (plan ruling 3): an engine without frame callbacks never
// exposes on `readyState`. A seek into a buffer hole leaves HAVE_FUTURE_DATA
// about a range the playhead is not in; the successor takes the picture only
// after its decoder counts new frames while its clock advances on the
// incumbent's second, under the same bound as the callback proof.
function withoutFrameCallbacks(counter){
  const h=harness({voluntary:false});
  delete h.target.requestVideoFrameCallback;
  h.target.requestVideoFrameCallback=undefined;
  if(counter) h.target.getVideoPlaybackQuality=()=>({totalVideoFrames:h.decoded});
  h.decoded=100;
  h.step=(ms,frames=0,advance=0)=>{
    h.advance(ms);h.decoded+=frames;h.target.currentTime+=advance;h.incumbent.currentTime+=advance;
    for(const [id,t] of [...h.timers])if(t.at<=h.now()){h.timers.delete(id);t.fn();}
  };
  return h;
}
test("a successor without frame callbacks is not exposed on readyState alone",()=>{
  const h=withoutFrameCallbacks(true);
  h.now=()=>h.ctx.performance.now();
  h.start();
  assert.equal(h.exposed.length,0,"readyState 4 and a landed seek are not a picture");
  for(let i=0;i<25;i++) h.step(40);
  assert.equal(h.exposed.length,0);
  assert.equal(h.failed.length,1);assert.match(h.failed[0],/decoded-frame deadline/);
  assert.equal(h.incumbent.muted,false,"the incumbent stays the one heard");
});
test("decoded frames at the aligned position expose the successor",()=>{
  const h=withoutFrameCallbacks(true);
  h.now=()=>h.ctx.performance.now();
  h.start();
  h.step(40,1,0.04);h.step(40,1,0.04);
  assert.equal(h.exposed.length,0,"two frames are not yet the monotonic proof");
  h.step(40,1,0.04);
  assert.equal(h.exposed.length,1);assert.equal(h.failed.length,0);
});
test("an engine with no decoded-frame counter refuses the exposure",()=>{
  const h=withoutFrameCallbacks(false);
  h.start();
  assert.equal(h.exposed.length,0);
  assert.equal(h.failed.length,1);assert.match(h.failed[0],/no decoded-frame observation/);
});

// Review 3 B2: the "no reopen" leg of the twenty-switch bar is what actually
// happened inside the ±2 s window, not a constant. Every seam outcome is
// reported after the window, reopened only when an ordinary reopen ran.
function seamHarness(){
  const timers=[],logs=[];
  const p={attemptId:"a1",sessionId:"successor",fileId:"f7",switchCommit:null,switchFrames:[]};
  const ctx=vm.createContext({
    PLAYER:p,performance:{now:()=>0},
    window:{PlurxPlaybackControl:control},
    setTimeout(fn,ms){timers.push({fn,ms});return timers.length;},clearTimeout(){},
    clientLog:row=>logs.push(row),playbackContext:()=>({})});
  vm.runInContext(fs.readFileSync(path.join(webPlayer,"prepared-switch-measurement.js"),"utf8"),ctx);
  return {ctx,p,timers,logs,
    report(outcome,state={sessionId:"successor"}){ctx.reportPreparedSeamAfterWindow(p,state,outcome);return state;},
    elapse(){for(const t of timers.splice(0)) t.fn();},
    seams(){return logs.filter(row=>row.event==="prepared_seam").map(row=>row.prepared_seam);}};
}
const control=require("../../crates/plurxd/src/web/playback-control.js");
test("a committed switch with no reopen in its window reports reopened false",()=>{
  const h=seamHarness();
  h.report("committed");
  assert.equal(h.seams().length,0,"nothing is reported before the window has elapsed");
  assert.ok(h.timers[0].ms>=control.PREPARED_SWITCH_WINDOW_MS);
  h.elapse();
  assert.deepEqual(h.seams().map(seam=>[seam.outcome,seam.reopened]),[["committed",false]]);
});
test("a reopen inside the window is reported, by attempt, session or a new player",()=>{
  for(const reopen of [
    h=>{h.p.attemptId="a2";},
    h=>{h.p.sessionId="reopened";},
    h=>{h.ctx.PLAYER={attemptId:"a9",sessionId:"x",fileId:"f7"};},
  ]){
    const h=seamHarness();
    h.report("committed");reopen(h);h.elapse();
    assert.deepEqual(h.seams().map(seam=>seam.reopened),[true]);
  }
  // The viewer closing the player, or opening another title, is not a reopen.
  for(const leave of [h=>{h.ctx.PLAYER=null;},h=>{h.ctx.PLAYER={attemptId:"b1",sessionId:"y",fileId:"other"};}]){
    const h=seamHarness();
    h.report("committed");leave(h);h.elapse();
    assert.deepEqual(h.seams().map(seam=>seam.reopened),[false]);
  }
});
test("a refused switch counts as reopened only when the reopen it owes ran",()=>{
  let h=seamHarness();
  h.report("refused");h.elapse();
  assert.deepEqual(h.seams().map(seam=>[seam.outcome,seam.reopened]),[["refused",false]]);
  h=seamHarness();
  h.report("switched_without_a_frame");h.p.attemptId="a2";h.elapse();
  assert.deepEqual(h.seams().map(seam=>[seam.outcome,seam.reopened]),[["switched_without_a_frame",true]]);
  // Reported once, however often the outcome is reached.
  h=seamHarness();
  const state=h.report("refused");h.report("refused",state);h.elapse();
  assert.equal(h.seams().length,1);
});
