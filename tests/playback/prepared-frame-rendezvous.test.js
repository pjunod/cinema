"use strict";
const test=require("node:test"),assert=require("node:assert/strict");
const fs=require("node:fs"),path=require("node:path"),vm=require("node:vm");
const webPlayer=path.join(__dirname,"../../crates/plurxd/src/web/player");
const frameSource=fs.readFileSync(path.join(webPlayer,"video-frames.js"),"utf8");
const source=fs.readFileSync(path.join(webPlayer,"prepared-replacement.js"),"utf8");
function harness({origin=600000,rate=1,voluntary=true}={}){
  let now=0,next=0,attached=true;
  const timers=new Map(),exposed=[],failed=[],pairs=[],logs=[];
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
  ctx.failPreparedReplacement=(p,s,reason)=>{failed.push(reason);p.prepared=null;};
  ctx.exposePreparedReplacement=(p,s,v,spare,filmMs)=>{exposed.push({p,s,v,spare,filmMs});};
  const meet=ctx.preparedFramesMeet;
  ctx.preparedFramesMeet=(...args)=>{const ok=meet(...args);pairs.push({args,ok});return ok;};
  function frame(element,mediaTime,displayMs,presentedFrames){
    const entry=element.callbacks.entries().next().value;assert.ok(entry,"owned frame callback is armed");
    element.callbacks.delete(entry[0]);element.currentTime=mediaTime;entry[1](displayMs,{mediaTime,expectedDisplayTime:displayMs,presentedFrames});
  }
  return {ctx,player,state,incumbent,target,timers,exposed,failed,pairs,logs,
    start(){ctx.exposePreparedReplacementAtFrame(player,state,incumbent,target);},
    warm(){for(let i=0;i<4;i++){now=i*1000/24;frame(target,17.76775+i/24,86400+i*1000/24,213+i);}},
    targetFrame(time,display,count){frame(target,time,display,count);},
    incumbentFrame(time,display,count){frame(incumbent,time,display,count);},
    advance(ms){now+=ms;},
    deadline(){now=800;for(const [id,t] of [...timers])if(t.at<=now){timers.delete(id);t.fn();}},
    supersede(){player.prepared={sessionId:"new"};},detach(){attached=false;}};
}
test("prepared HDR handoff waits for a later aligned frame pair within its original budget",()=>{
  const h=harness();h.start();h.warm();
  h.incumbentFrame(17.976,86558.4,100);
  assert.equal(h.pairs.at(-1).ok,false,"the retained Air-shaped 49.7ms pair exceeds a 24fps frame");
  assert.equal(h.failed.length,0,"one unaligned callback does not terminate the 800ms rendezvous");
  assert.equal(h.exposed.length,0,"mismatch never exposes picture or changes audible ownership");
  assert.equal(h.incumbent.muted,false);assert.equal(h.target.muted,true);
  h.advance(34);h.targetFrame(17.93458,86558.4,217);
  assert.equal(h.pairs.at(-1).ok,true,"the later successor callback supplies the aligned display pair");assert.equal(h.exposed.length,1);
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

// Two real clocks: each decoder delivers its next 24 fps frame at its own
// playback rate, and the successor starts `offsetMs` from the incumbent.
function playPair(h,offsetMs,{until=800,stamp=(side,now)=>now}={}){
  const step=1000/24,start=17.75;
  const side=(element,media)=>({element,media,at:0,count:100});
  const incumbent=side(h.incumbent,start),target=side(h.target,start+offsetMs/1000);
  let now=0;
  while(now<until&&!h.exposed.length&&!h.failed.length){
    const next=incumbent.at<=target.at?incumbent:target;
    h.advance(next.at-now);now=next.at;
    const entry=next.element.callbacks.entries().next().value;
    next.element.currentTime=next.media;
    if(entry){
      next.element.callbacks.delete(entry[0]);
      entry[1](now,{mediaTime:next.media,expectedDisplayTime:stamp(next===incumbent?"incumbent":"target",now),presentedFrames:next.count});
    }
    next.media+=step/1000;next.count++;
    next.at+=step/next.element.playbackRate;
  }
  if(!h.exposed.length&&!h.failed.length) h.deadline();
  return h;
}
test("a successor that landed ahead of the incumbent waits for it and switches",()=>{
  for(const ahead of [50,83,125]){
    const h=harness({origin:0});h.state.hls={};h.start();
    playPair(h,ahead);
    assert.deepEqual(h.failed,[],`${ahead} ms ahead`);
    assert.equal(h.exposed.length,1);
    assert.equal(h.target.playbackRate,1,"the viewer's rate is back before the switch");
    assert.equal(h.incumbent.playbackRate,1,"only the hidden player changes rate");
    assert.equal(h.pairs.at(-1).ok,true,"exposure still needs the one-frame proof");
  }
});
test("a successor that landed behind the incumbent still catches up and switches",()=>{
  for(const behind of [50,83,125]){
    const h=harness({origin:0});h.state.hls={};h.start();
    playPair(h,-behind);
    assert.deepEqual(h.failed,[],`${behind} ms behind`);
    assert.equal(h.exposed.length,1);assert.equal(h.target.playbackRate,1);
  }
});
// Measured in WebKit: each MSE element stamps display times on its own clock,
// days behind the page's and seconds apart between two players.
const webkitStamps={
  "both players":(side,now)=>now-(side==="incumbent"?823975600:823980328),
  "the successor only":(side,now)=>side==="incumbent"?now:now-823980328,
  "the incumbent only":(side,now)=>side==="incumbent"?now-823975600:now,
};
test("players whose display times are on different clocks still meet and switch",()=>{
  for(const [name,stamp] of Object.entries(webkitStamps)) for(const offset of [-125,-20,0,20,125]){
    const h=harness({origin:0});h.state.hls={};h.start();
    playPair(h,offset,{stamp});
    assert.deepEqual(h.failed,[],`${name}, ${offset} ms`);
    assert.equal(h.exposed.length,1);assert.equal(h.target.playbackRate,1);
  }
});
test("different display clocks do not hide a real misalignment",()=>{
  const stamp=webkitStamps["both players"];
  for(const offset of [-400,400]){
    const h=harness({origin:0});h.state.hls={};h.start();
    playPair(h,offset,{stamp});
    assert.equal(h.exposed.length,0,`${offset} ms`);assert.equal(h.failed.length,1);
    const reported=Number(/offset_ms=(-?\d+)/.exec(h.failed[0])[1]);
    assert.ok(Math.abs(reported-offset)<=42,`reports the real offset, not the clocks': ${reported}`);
  }
});
// The same players on a 60 Hz page. At each refresh an element shows the latest
// frame its clock has reached, so a callback runs up to a refresh late. `lagMs`
// puts the successor's picture behind its own clock. Returns how far the
// successor's picture really was from the incumbent's when the switch ended.
function playOnRefreshes(h,offsetMs,{phase=0,targetPhase=0,rate=1,lagMs=0,fps=24}={}){
  const refresh=1000/60,step=1/fps,start=17.75;
  const side=(name,element,position,lag)=>({name,element,position,lag,shown:-1});
  const incumbent=side("incumbent",h.incumbent,start+phase/1000,0);
  const target=side("target",h.target,start+(phase+targetPhase+offsetMs)/1000,lagMs/1000);
  let now=0;
  while(now<800&&!h.exposed.length&&!h.failed.length){
    for(const s of [incumbent,target]){
      if(h.exposed.length||h.failed.length) break;
      s.element.currentTime=s.position;
      const frame=Math.floor((s.position-s.lag)/step+1e-6);
      if(frame<=s.shown) continue;
      s.shown=frame;
      const entry=s.element.callbacks.entries().next().value;
      if(!entry) continue;
      s.element.callbacks.delete(entry[0]);
      entry[1](now,{mediaTime:frame*step,expectedDisplayTime:webkitStamps["both players"](s.name,now),presentedFrames:frame});
    }
    if(h.exposed.length||h.failed.length) break;
    for(const s of [incumbent,target]) s.position+=refresh*s.element.playbackRate/1000;
    h.advance(refresh);now+=refresh;
  }
  const real=(target.position-target.lag-incumbent.position)*1000;
  if(!h.exposed.length&&!h.failed.length) h.deadline();
  return real;
}
// In WebKit both players' clocks were steady to about 1 ms, and no picture
// lagged its clock beyond the refresh, so here the limit is exactly one frame.
test("late frame callbacks never let a picture more than one frame out take over",()=>{
  for(const fps of [24,30,60]) for(const rate of [1,2]){
    let switched=0,starts=0;
    for(let offset=-240;offset<=240;offset+=8) for(const [phase,targetPhase] of [[0,0],[5,3],[9,11],[14,6]]){
      const h=harness({origin:0,rate});h.state.hls={};h.start();starts++;
      const real=playOnRefreshes(h,offset,{phase,targetPhase,rate,fps});
      if(!h.exposed.length) continue;
      switched++;
      assert.ok(Math.abs(real)<=1000/fps+1,
        `${fps} fps, ${offset} ms, phases ${phase}/${targetPhase}, rate ${rate}: ${real} ms out when shown`);
    }
    assert.ok(switched>=starts*0.95,`${fps} fps, rate ${rate}: ${switched} of ${starts} still switch`);
  }
});
test("a picture far behind its own clock cannot take over on the clock's word",()=>{
  for(const lagMs of [60,80,120,200]) for(const phase of [0,4,8,12]){
    const h=harness({origin:0});h.state.hls={};h.start();
    const real=playOnRefreshes(h,0,{phase,lagMs});
    // Delivery is known to a refresh, so that is how far past a frame it can be.
    if(h.exposed.length) assert.ok(Math.abs(real)<=1000/24+1000/60,
      `${lagMs} ms behind, phase ${phase}: ${real} ms out when shown`);
  }
});
test("a refused frame rendezvous reports which side was ahead",()=>{
  for(const [offset,shown] of [[400,"offset_ms=400"],[-400,"offset_ms=-400"]]){
    const h=harness({origin:0});h.state.hls={};h.start();
    playPair(h,offset);
    assert.equal(h.exposed.length,0);assert.match(h.failed[0],new RegExp(`${shown} `));
  }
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

// Safari, 2026-12-31: the second corrective seek of two 24 fps switches landed
// 45 ms behind, 3 ms past one frame. The decoded-frame step closes that.
async function seeksThatMissBy(missMs,{callbacks=true}={}){
  const h=harness({origin:0,voluntary:false});h.state.hls={};h.player.hitches={fps:24};
  h.incumbent.currentTime=17.75;h.target.currentTime=17;h.seeks=0;
  if(!callbacks) h.target.requestVideoFrameCallback=undefined;
  h.ctx.detachPreparedOverlapListeners=()=>{};
  h.ctx.preparedAlignSeek=async(spare)=>{h.seeks++;spare.currentTime=h.incumbent.currentTime-missMs/1000;return true;};
  h.ctx.commitPreparedReplacement(h.player,h.state);
  await new Promise(resolve=>setImmediate(resolve));
  return h;
}
test("a last corrective seek just past one frame is finished by the decoded-frame step",async()=>{
  for(const miss of [45,125,-45]){
    const h=await seeksThatMissBy(miss);
    assert.equal(h.seeks,2);assert.deepEqual(h.failed,[],`${miss} ms`);
    assert.equal(h.exposed.length,0,"a clock this far out is not exposed on its own");
    playPair(h,-miss);
    assert.deepEqual(h.failed,[],`${miss} ms`);assert.equal(h.exposed.length,1);
    assert.equal(h.pairs.at(-1).ok,true,"exposure still needs the one-frame proof");
    assert.equal(h.target.playbackRate,1);assert.equal(h.incumbent.playbackRate,1);
  }
});
test("a seek too far out, or an engine without frame callbacks, is still refused",async()=>{
  for(const h of [await seeksThatMissBy(300),await seeksThatMissBy(45,{callbacks:false})]){
    assert.equal(h.exposed.length,0);assert.match(h.failed[0],/could not align: attempt=2/);
  }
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
