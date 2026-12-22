"use strict";
// AC-5, web: the preparation deadline on the wire
// (docs/playback-control/PREPARATION-DEADLINE-ON-THE-WIRE.md). The shipped
// prepared-replacement and switch-measurement scripts run against an injected
// performance clock, wall clock, timers and frame callbacks; only the
// successor's media pipeline is stubbed.
const test=require("node:test"),assert=require("node:assert/strict");
const fs=require("node:fs"),path=require("node:path"),vm=require("node:vm");
const control=require("../../crates/plurxd/src/web/playback-control.js");
const web=path.join(__dirname,"../../crates/plurxd/src/web/player");
const ACTION="44444444-4444-4444-8444-444444444444";
const NEWER="55555555-5555-4555-8555-555555555555";
const SESSION="66666666-6666-4666-8666-666666666666";
function offer(extra={},actionId=ACTION){
  return {type:control.PREPARE_ACTION_TAG,action_id:actionId,session_id:SESSION,
    playlist_url:`/api/v1/hls/${SESSION}/index.m3u8`,media_origin_ms:0,
    effective_selection:{quality_auto:true,height:1080,audio_track:null,subtitle_burn:null,
      audio_offset_ms:0,codec:"server_selected",dynamic_range:"sdr"},...extra};
}

function harness(){
  let perf=5000,wall=1_800_000_000_000,next=0;
  const timers=new Map(),frames=new Map(),acks=[],logs=[],begun=[],resumed=[],notified=[];
  const incumbent={id:"video",style:{},paused:false,removeEventListener(){}};
  const spare={id:"video-prepared",style:{},pause(){},removeAttribute(){},load(){},setAttribute(){}};
  const player={fileId:7,offset:0,vod:false,controlIntentGeneration:0,directedChange:null};
  const ctx=vm.createContext({PLAYER:player,window:{PlurxPlaybackControl:control},PlurxPlaybackControl:control,
    document:{getElementById:id=>id==="video"?incumbent:id==="video-prepared"?spare:null},
    performance:{now:()=>perf},
    setTimeout(fn,ms){const id=++next;timers.set(id,{fn,at:perf+ms});return id;},
    clearTimeout:id=>timers.delete(id),
    requestAnimationFrame(fn){const id=++next;frames.set(id,fn);return id;},
    cancelAnimationFrame:id=>frames.delete(id),
    clientLog:row=>logs.push(row),playbackContext:()=>({}),raisePlaybackSurface(){},
    playbackSurfaceGeneration:()=>null,fallBackDirectedChange(){},playbackOwnsAttachedMedia:()=>true,
    destroyHlsInstance(_,hls){if(hls) hls.destroyed=true;},reportPreparedSeamAfterWindow(){}});
  vm.runInContext(fs.readFileSync(path.join(web,"prepared-replacement.js"),"utf8"),ctx);
  vm.runInContext(fs.readFileSync(path.join(web,"prepared-switch-measurement.js"),"utf8"),ctx);
  ctx.queuePlaybackControlAcknowledgement=(p,id,state)=>{acks.push([id,state]);};
  ctx.beginPreparedReplacement=(p,action)=>{
    const state={actionId:action.action_id,sessionId:action.session_id,state:"building",
      incumbentElement:incumbent,hls:{destroyed:false}};
    p.prepared=state;begun.push(state);return state;
  };
  const shippedNotePreparedBuffer=ctx.notePreparedBuffer;
  ctx.notePreparedBuffer=(p,state)=>{resumed.push(state);};
  const clock=new control.ElapsedClock({perfNow:()=>perf,wallNow:()=>wall,
    onDiscontinuity:reason=>ctx.notePreparedClockDiscontinuity(player,clock,reason)});
  const reporter={clock,notify(){notified.push(perf);return null;}};
  player.controlReporter=reporter;
  // The shipped reply hook, in the order `startPlaybackControl` runs it.
  function reply(sent,action){
    const exchange={clock,sent,reporter};
    const prepare=action&&action.type===control.PREPARE_ACTION_TAG?action:null;
    if(prepare) ctx.handlePreparedReplacementAction(player,prepare,exchange);
    ctx.notePreparedDeadlineReply(player,exchange,prepare);
  }
  return {ctx,player,clock,reporter,incumbent,spare,shippedNotePreparedBuffer,timers,frames,acks,logs,begun,resumed,notified,reply,
    // A control request leaving, as `Reporter.drain` marks it.
    send:()=>clock.mark(),
    // Both clocks advance together; due timers fire.
    advance(ms,{perfMs=ms,wallMs=ms}={}){
      perf+=perfMs;wall+=wallMs;
      for(const [id,t] of [...timers].sort((a,b)=>a[1].at-b[1].at))
        if(t.at<=perf&&timers.has(id)){timers.delete(id);t.fn();}
    },
    // A suspended page: wall time passes, `performance.now()` does not.
    sleep(ms){wall+=ms;},
    stepWall(ms){wall+=ms;},
    paint(){for(const [id,fn] of [...frames]){frames.delete(id);fn(perf);}},
    failed:()=>acks.filter(([,state])=>state==="failed"),
  };
}

test("the deadline lapsing in the reversible phase sends failed, stops fetching and keeps the incumbent",()=>{
  const h=harness();
  const sent=h.send();
  h.advance(200);
  h.reply(sent,offer({expires_in_ms:10_000}));
  assert.equal(h.begun.length,1);
  const state=h.begun[0],pipeline=state.hls;
  // Counted from the request's send, less the 3 s commit reserve: 7 s.
  h.advance(6_700);
  assert.deepEqual(h.failed(),[],"still inside the budget");
  assert.equal(h.player.prepared,state);
  h.advance(200);
  assert.deepEqual(h.acks,[[ACTION,"failed"]],"the ordinary failed acknowledgement, no new wire field");
  assert.equal(h.player.prepared,null,"the successor is freed");
  assert.equal(pipeline.destroyed,true,"fetching stops");
  assert.equal(h.ctx.document.getElementById("video"),h.incumbent,"the incumbent is still the picture");
  assert.equal(h.incumbent.paused,false);
  assert.match(h.logs.at(-1).message,/failed: expired: deadline passed/,"expired is said only in the client log");
  assert.equal(h.timers.size,0);assert.equal(h.frames.size,0);
});

test("an offer without expires_in_ms behaves as before: no deadline, no timers",()=>{
  const h=harness();
  h.reply(h.send(),offer());
  assert.equal(h.begun.length,1);
  assert.equal(h.begun[0].deadline,undefined);
  assert.equal(h.timers.size,0);
  h.advance(600_000);
  assert.deepEqual(h.acks,[]);
  // A discontinuity has nothing to revalidate.
  h.ctx.notePlaybackClockDiscontinuity("visible");
  h.reply(h.send(),{type:"none"});
  assert.deepEqual(h.acks,[]);assert.equal(h.player.prepared,h.begun[0]);
});

test("exposure and commit settlement ignore the deadline, and queued callbacks find nothing to do",()=>{
  const h=harness();
  h.reply(h.send(),offer({expires_in_ms:10_000}));
  const state=h.begun[0];
  const [timer]=[...h.timers.values()];const [frame]=[...h.frames.values()];
  // What `exposePreparedReplacement` does to the reversible owner: the staging
  // is no longer `p.prepared`; the reveal and then settlement own it.
  h.player.prepared=null;h.player.preparedCommitting=state;state.state="committed";
  h.advance(60_000);
  timer.fn();frame(0);
  assert.deepEqual(h.acks,[],"no failed for an action that is exposed or committing");
  assert.equal(h.player.preparedCommitting,state);
});

test("the last reversible point withdraws a lapsed staging instead of exposing it",()=>{
  const h=harness();
  h.reply(h.send(),offer({expires_in_ms:10_000}));
  const state=h.begun[0];
  h.timers.clear();h.frames.clear();
  h.advance(7_500);
  assert.equal(h.ctx.exposePreparedReplacement(h.player,state,h.incumbent,{},0),false);
  assert.deepEqual(h.acks,[[ACTION,"failed"]]);
  assert.equal(h.player.prepared,null);assert.equal(h.player.hls,undefined,"nothing was swapped");
});

test("a duplicate offer with a smaller value shortens the running deadline; none lengthens it",()=>{
  const h=harness();
  h.reply(h.send(),offer({expires_in_ms:20_000}));
  h.advance(1_000);
  h.reply(h.send(),offer({expires_in_ms:5_000}));
  assert.equal(h.begun.length,1,"the same action is not built twice");
  h.advance(500);
  h.reply(h.send(),offer({expires_in_ms:60_000}));
  h.reply(h.send(),offer());
  // 1 s + 5 s - 3 s reserve = 3 s from the first send.
  h.advance(1_400);
  assert.deepEqual(h.acks,[]);
  h.advance(200);
  assert.deepEqual(h.acks,[[ACTION,"failed"]]);
});

test("a response arriving after its budget is spent withdraws before staging",()=>{
  const h=harness();
  const sent=h.send();
  h.advance(9_000);
  h.reply(sent,offer({expires_in_ms:10_000}));
  assert.equal(h.begun.length,0,"no successor is fetched");
  assert.deepEqual(h.acks,[[ACTION,"failed"]]);
  h.reply(h.send(),offer({expires_in_ms:0}));
  assert.equal(h.begun.length,0,"the settled offer's replay is recognised");
});

test("resuming after a sleep that spent the budget withdraws at once",()=>{
  const h=harness();
  h.reply(h.send(),offer({expires_in_ms:30_000}));
  h.sleep(120_000);
  h.ctx.notePlaybackClockDiscontinuity("resume");
  assert.deepEqual(h.acks,[[ACTION,"failed"]]);
  assert.equal(h.player.prepared,null);
});

test("a stale queued timer or frame callback is a no-op",()=>{
  const h=harness();
  h.reply(h.send(),offer({expires_in_ms:10_000}));
  const first=h.begun[0];
  const [timer]=[...h.timers.values()];const [frame]=[...h.frames.values()];
  // Superseded by a newer action with a longer budget.
  h.reply(h.send(),offer({expires_in_ms:120_000},NEWER));
  assert.deepEqual(h.acks,[[ACTION,"aborted"]]);
  h.advance(20_000);
  timer.fn();frame(0);
  assert.deepEqual(h.acks,[[ACTION,"aborted"]],"the old action's timer does not fail the newer one");
  assert.equal(h.player.prepared,h.begun[1]);
  // The same action re-armed: the older arming's queued callback does nothing.
  const [armed]=[...h.timers.values()];
  h.reply(h.send(),offer({expires_in_ms:110_000},NEWER));
  armed.fn();
  assert.equal(h.player.prepared,h.begun[1]);
  assert.equal(first.deadline.timer,null);
});

test("a first offer buffered across a discontinuity starts no successor; the next exchange's does",()=>{
  const h=harness();
  const before=h.send();
  h.ctx.notePlaybackClockDiscontinuity("visible");
  h.reply(before,offer({expires_in_ms:300_000}));
  assert.equal(h.begun.length,0);
  assert.equal(h.notified.length,1,"a fresh exchange is asked for");
  assert.equal(h.logs.at(-1).detail,"stale_offer");
  h.reply(h.send(),offer({expires_in_ms:300_000}));
  assert.equal(h.begun.length,1);
  assert.deepEqual(h.acks,[]);
});

test("a reply in flight across a sleep is detected when it lands and starts nothing",()=>{
  const h=harness();
  const sent=h.send();
  h.sleep(30_000);
  h.reply(sent,offer({expires_in_ms:300_000}));
  assert.equal(h.begun.length,0,"performance and wall deltas diverged by more than a second");
});

test("revalidation: a pre-sleep reply never counts, a fresh one resumes, no TTL holds",()=>{
  const h=harness();
  h.reply(h.send(),offer({expires_in_ms:120_000}));
  const state=h.begun[0];
  const buffered=h.send();
  h.ctx.notePlaybackClockDiscontinuity("visible");
  assert.equal(state.deadline.revalidating,true);
  assert.equal(h.notified.length,1);
  // Held at the commit point while revalidating.
  assert.equal(h.ctx.commitPreparedReplacement(h.player,state),false);
  assert.equal(state.state,"building");
  h.reply(buffered,offer({expires_in_ms:120_000}));
  assert.equal(state.deadline.revalidating,true,"built before the sleep: not revalidation");
  h.reply(h.send(),offer({expires_in_ms:100_000}));
  assert.equal(state.deadline.revalidating,false);
  assert.deepEqual(h.resumed,[state],"the held staging resumes");
  assert.deepEqual(h.acks,[]);
  // Without a TTL (an older relay, or a replayed answer), revalidation is not
  // complete: the staging stays held, nothing is acknowledged, and another
  // exchange is asked for.
  h.ctx.notePlaybackClockDiscontinuity("pageshow");
  const before=h.notified.length;
  h.reply(h.send(),offer());
  assert.equal(state.deadline.revalidating,true);
  assert.deepEqual(h.acks,[]);
  assert.equal(h.player.prepared,state);
  assert.ok(h.notified.length>before,"asks for a fresh exchange");
  assert.equal(h.ctx.commitPreparedReplacement(h.player,state),false,"still held");
});

test("revalidation withdraws on an explicit zero, and a newer offer replaces it",()=>{
  for(const answer of [offer({expires_in_ms:0}),offer({expires_in_ms:90_000},NEWER)]){
    const h=harness();
    h.reply(h.send(),offer({expires_in_ms:120_000}));
    h.ctx.notePlaybackClockDiscontinuity("resume");
    h.reply(h.send(),answer);
    assert.deepEqual(h.acks[0],[ACTION,answer.action_id===NEWER?"aborted":"failed"]);
    assert.notEqual(h.player.prepared,h.begun[0]);
  }
});

test("a revalidation reply that leaves the offer out holds the staging, never withdraws it",()=>{
  const h=harness();
  h.reply(h.send(),offer({expires_in_ms:120_000}));
  const state=h.begun[0];
  h.ctx.notePlaybackClockDiscontinuity("resume");
  const before=h.notified.length;
  h.reply(h.send(),{type:"none"});
  assert.deepEqual(h.acks,[],"absence is not withdrawal (F-4)");
  assert.equal(h.player.prepared,state);
  assert.equal(state.deadline.revalidating,true);
  assert.ok(h.notified.length>before,"asks for a fresh exchange");
  // A later current reply that carries the offer with a TTL completes it.
  h.reply(h.send(),offer({expires_in_ms:100_000}));
  assert.equal(state.deadline.revalidating,false);
});

// A native successor on the shipped attach path, at the point where only its
// `loadedmetadata` is still to come.
function nativeStaging(h){
  const listeners=new Map(),calls=[];
  let at=0;
  Object.assign(h.spare,{readyState:1,seeking:false,buffered:{length:0},
    addEventListener:(name,fn)=>listeners.set(name,fn),
    removeEventListener:(name,fn)=>{if(listeners.get(name)===fn) listeners.delete(name);},
    play(){calls.push("play");}});
  Object.defineProperty(h.spare,"currentTime",{configurable:true,get:()=>at,
    set(value){at=value;calls.push(`seek ${value}`);}});
  Object.assign(h.ctx,{tok:url=>url,playbackFilmPositionMs:()=>10_000,
    preparedChaseTargetSec:()=>13});
  h.reply(h.send(),offer({expires_in_ms:120_000}));
  const state=h.begun[0];
  Object.assign(state,{hls:null,metadata:false,buffered:false,mediaOriginMs:0,startAtSec:0});
  h.ctx.preparedNativeAttach(h.player,state,h.spare);
  return {state,calls,metadata:()=>listeners.get("loadedmetadata")()};
}

test("metadata that lands while revalidating seeks, plays and acknowledges only once revalidated",()=>{
  const h=harness(),native=nativeStaging(h);
  h.ctx.notePlaybackClockDiscontinuity("resume");
  h.reply(h.send(),{type:"none"});
  native.metadata();
  assert.deepEqual(native.calls,[],"no seek and no play while the time left is unknown");
  assert.deepEqual(h.acks,[]);
  h.reply(h.send(),offer());
  assert.deepEqual(native.calls,[],"a reply without a TTL still holds it");
  h.reply(h.send(),offer({expires_in_ms:100_000}));
  assert.deepEqual(native.calls,["seek 13","play"],"the deferred step runs once");
  assert.deepEqual(h.acks,[[ACTION,"metadata_ready"]]);
  h.ctx.notePlaybackClockDiscontinuity("visible");
  h.reply(h.send(),offer({expires_in_ms:90_000}));
  assert.deepEqual(native.calls,["seek 13","play"],"and never again");
});

test("a deferred metadata step is dropped when revalidation withdraws the staging",()=>{
  const h=harness(),native=nativeStaging(h);
  h.ctx.notePlaybackClockDiscontinuity("resume");
  native.metadata();
  h.reply(h.send(),offer({expires_in_ms:0}));
  assert.deepEqual(native.calls,[]);
  assert.deepEqual(h.acks,[[ACTION,"failed"]]);
});

test("without a discontinuity metadata runs at once",()=>{
  const h=harness(),native=nativeStaging(h);
  native.metadata();
  assert.deepEqual(native.calls,["seek 13","play"]);
  assert.deepEqual(h.acks,[[ACTION,"metadata_ready"]]);
});

test("the buffer chase waits for revalidation, and never starts past the deadline",()=>{
  const h=harness(),{state}=nativeStaging(h);
  const chased=[];
  h.ctx.preparedSuccessorBehind=()=>true;
  h.ctx.preparedChaseIncumbent=()=>{chased.push(1);};
  h.ctx.notePlaybackClockDiscontinuity("resume");
  h.shippedNotePreparedBuffer(h.player,state);
  assert.deepEqual(chased,[],"held while revalidating");
  h.reply(h.send(),offer({expires_in_ms:100_000}));
  h.shippedNotePreparedBuffer(h.player,state);
  assert.deepEqual(chased,[1]);
  h.timers.clear();h.frames.clear();
  h.advance(100_000);
  h.shippedNotePreparedBuffer(h.player,state);
  assert.deepEqual(chased,[1]);
  assert.deepEqual(h.failed(),[[ACTION,"failed"]]);
});

test("a second discontinuity during revalidation restarts it",()=>{
  const h=harness();
  h.reply(h.send(),offer({expires_in_ms:120_000}));
  const state=h.begun[0];
  h.ctx.notePlaybackClockDiscontinuity("visible");
  const first=h.send();
  h.ctx.notePlaybackClockDiscontinuity("resume");
  h.reply(first,offer({expires_in_ms:100_000}));
  assert.equal(state.deadline.revalidating,true);
  // One per discontinuity, and one for the stale reply.
  assert.equal(h.notified.length,3);
  h.reply(h.send(),offer({expires_in_ms:100_000}));
  assert.equal(state.deadline.revalidating,false);
});

test("a frozen performance clock and a backwards wall step never give time back, and force revalidation",()=>{
  const h=harness();
  h.reply(h.send(),offer({expires_in_ms:10_000}));
  const state=h.begun[0];
  h.advance(2_000);
  const seen=[h.clock.sample()];
  h.stepWall(-60_000);
  seen.push(h.clock.sample());
  assert.equal(state.deadline.revalidating,true,"the backwards step is a discontinuity");
  h.stepWall(1_000);
  seen.push(h.clock.sample());
  assert.deepEqual(seen,[2_000,2_000,3_000],"nondecreasing; the wall's forward step after it still counts");
  // The deadline stays where the server put it (7 s from the send); the wall
  // second counted above brings it a second closer on the elapsed timeline.
  h.advance(3_700);h.paint();
  assert.deepEqual(h.acks,[]);
  h.advance(400);h.paint();
  assert.deepEqual(h.acks,[[ACTION,"failed"]]);
});

test("a paused performance clock on a visible tab is caught by the per-frame check",()=>{
  const h=harness();
  h.reply(h.send(),offer({expires_in_ms:60_000}));
  const state=h.begun[0];
  h.paint();
  assert.equal(state.deadline.revalidating,false);
  h.advance(5_000,{perfMs:0});
  h.paint();
  assert.equal(state.deadline.revalidating,true);
  assert.equal(h.notified.length,1);
  assert.ok(h.frames.size>0,"the frame check keeps running while reversible");
});

test("the reporter marks every send on its clock and treats a late cadence timer as a discontinuity",async()=>{
  let perf=0,wall=0;
  const clock=new control.ElapsedClock({perfNow:()=>perf,wallNow:()=>wall});
  const timers=new Map(),exchanges=[];let next=0;
  const snapshot={demand:"active",position_ms:1000,buffered_from_ms:1000,buffered_through_ms:11000,
    playback_rate:1,render_state:"rendering",seek_target_ms:null,observed_download_bps:null,
    selection:{quality:{mode:"auto"},audio_track:0,subtitle:{mode:"off",track:null},audio_offset_ms:0,
      codec:"auto",dynamic_range:"auto"},
    capabilities:{platform:"web",max_height:1080,codecs:["h264"],dynamic_ranges:["sdr"],dual_player_preparation:true},
    observation:null,acknowledgement:null};
  const owner=Object.freeze({lifecycleId:"test",attachmentGeneration:1});
  const reporter=new control.Reporter({
    bootstrap:{protocol:control.PROTOCOL,url:"/api/v1/hls/s/control",
      generation:"11111111-1111-4111-8111-111111111111",control_epoch:1,next_exchange_ms:5000,lease_timeout_ms:300000},
    clientInstanceId:"22222222-2222-4222-8222-222222222222",clock,now:()=>perf,
    capture:()=>control.capture(snapshot,0,owner),
    send:async(url,request)=>({protocol:control.PROTOCOL,generation:request.generation,
      control_epoch:request.control_epoch,accepted_sequence:request.sequence,action:{type:"none"}}),
    setTimer(fn,ms){const id=++next;timers.set(id,{fn,ms});return id;},clearTimer:id=>timers.delete(id),
    onExchange:event=>exchanges.push(event)});
  perf=wall=250;
  reporter.start();
  for(let i=0;i<8;i++) await Promise.resolve();
  assert.deepEqual(exchanges[0].sent,{elapsed:250,epoch:0});
  const cadence=[...timers.values()].find(t=>t.ms===5000);
  assert.ok(cadence);
  // Fired 4 s late on the wall clock (a throttled or suspended page).
  wall+=9000;perf+=9000;
  wall+=4000;
  cadence.fn();
  for(let i=0;i<8;i++) await Promise.resolve();
  assert.equal(clock.epoch>=1,true);
  assert.equal(exchanges[1].sent.epoch,clock.epoch,"the exchange sent after it belongs to the new epoch");
  assert.equal(exchanges[1].sent.elapsed,13_250);
  reporter.stop();
});

test("a malformed expires_in_ms is a malformed preparation",()=>{
  assert.equal(control.validPreparation(offer({expires_in_ms:5000})),true);
  assert.equal(control.validPreparation(offer({expires_in_ms:null})),true);
  for(const bad of [-1,1.5,"5000",Number.MAX_SAFE_INTEGER+2])
    assert.equal(control.validPreparation(offer({expires_in_ms:bad})),false,String(bad));
});
