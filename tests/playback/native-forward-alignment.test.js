"use strict";
const test=require("node:test"),assert=require("node:assert/strict");
const fs=require("node:fs"),path=require("node:path"),vm=require("node:vm");
const web=path.resolve(__dirname,"../../crates/plurxd/src/web/player");
const ranges=rows=>({get length(){return rows.length;},start:i=>rows[i][0],end:i=>rows[i][1]});
async function flush(){for(let turn=0;turn<8;turn++)await Promise.resolve();}

// Media seeks and frame callbacks are asynchronous browser inputs. The actual
// alignment, seek waiter, hold and paired-frame proof run without replacement.
// Only the final physical exposure and transport-independent ACK sink are seams.
function harness({origin=0,rate=1,latency=97,warmAfter=150,landingOffset=0,
  neverSeek=false,staleSeeked=false,mse=false,growAtWarm=0,buffer=[[1890,1913.876]],
  sound=null}={}){
  let now=0,next=0,attached=true,runway=40,sparePosition=1894.851;
  const timers=new Map(),seeks=[],failed=[],exposed=[],logs=[];
  const timer=(fn,ms)=>{const id=++next;timers.set(id,{fn,at:now+ms});return id;};
  const element=time=>Object.assign(new EventTarget(),{currentTime:time,paused:false,seeking:false,
    readyState:4,playbackRate:rate,muted:true,style:{},src:mse?"blob:fixture":"native.m3u8",
    buffered:ranges(buffer),callbacks:new Map(),pauseCalls:0,playCalls:0,
    pause(){this.pauseCalls++;this.paused=true;this.dispatchEvent(new Event("pause"));},
    play(){this.playCalls++;this.paused=false;this.dispatchEvent(new Event("playing"));return Promise.resolve();},
    requestVideoFrameCallback(fn){const id=++next;this.callbacks.set(id,fn);return id;},
    cancelVideoFrameCallback(id){this.callbacks.delete(id);},
    removeAttribute(){},setAttribute(){},load(){},emit(name){this.dispatchEvent(new Event(name));}});
  const incumbent=element(1911.813+origin/1000),spare=element(sparePosition);incumbent.muted=false;
  Object.defineProperty(spare,"currentTime",{get:()=>sparePosition,set(wanted){
    seeks.push({wanted,at:now,paused:spare.paused});
    spare.seeking=true;spare.readyState=2;spare.emit("seeking");
    if(staleSeeked)timer(()=>spare.emit("seeked"),20);
    if(neverSeek)return;
    const delay=Array.isArray(latency)?latency[Math.min(seeks.length-1,latency.length-1)]:latency;
    timer(()=>{sparePosition=wanted+landingOffset;spare.seeking=false;
      spare.readyState=warmAfter===0?4:2;spare.emit("seeked");
      if(warmAfter>0)timer(()=>{
        if(growAtWarm>0)spare.buffered=ranges(buffer.map(([start,end])=>[start,end+growAtWarm]));
        spare.readyState=4;spare.emit("canplay");},warmAfter);
    },delay);
  }});
  // WebKit holds a player's clock while its sound output starts, whether that
  // is at an audible play or at a later unmute.
  let stalledUntil=0,unmutes=0;
  if(sound){
    incumbent.volume=0.8;incumbent.muted=!!sound.viewerMuted;
    let volume=1;
    Object.defineProperty(spare,"volume",{get:()=>volume,set(value){
      const before=volume;if(!sound.fixedVolume)volume=value;
      // iOS reports the write, then takes it back from a later task.
      if(sound.lateRevert)timer(()=>{volume=before;},0);
    }});
    // A mute change makes WebKit drop the buffer and load it again.
    let muted=true;
    Object.defineProperty(spare,"muted",{get:()=>muted,set(value){
      if(value===muted)return;
      muted=value;if(!value)unmutes++;
      if(sound.refillMs==null)return;
      const drop=()=>{dropped=true;if(!spare.seeking)spare.readyState=2;
        timer(()=>{dropped=false;if(!spare.seeking)spare.readyState=4;},sound.refillMs);};
      if(sound.dropMs)timer(drop,sound.dropMs);else drop();
    }});
    // After a drop, a paused player reloads only the segment it stands in.
    let dropped=false,reloading=false,rows=spare.buffered;
    Object.defineProperty(spare,"buffered",{set(value){rows=value;},get(){
      if(dropped){reloading=true;return ranges([]);}
      if(!sound.segment||!reloading||!spare.paused){if(!spare.paused)reloading=false;return rows;}
      const start=Math.floor(sparePosition/sound.segment)*sound.segment;
      return ranges([[start,start+sound.segment]]);
    }});
    const play=spare.play;
    spare.play=function(){
      if(spare.muted||!(volume>0)){stalledUntil=now;return play.call(spare);}
      if(sound.refused)return Promise.reject(Object.assign(new Error("gesture"),{name:"NotAllowedError"}));
      stalledUntil=now+(Array.isArray(sound.startMs)?sound.startMs.shift():sound.startMs);
      return play.call(spare);
    };
  }
  const state={actionId:"forward-action",sessionId:"successor",mediaOriginMs:origin,state:"committing",
    bufferReadyAtMs:0,stageAtMs:0,incumbentElement:incumbent,hls:mse?{}:null};
  const player={prepared:state,offset:0,vod:false,hitches:{fps:24},wantsPlayback:true};
  const ctx=vm.createContext({PLAYER:player,document:{getElementById:id=>id==="video"?incumbent:spare},
    performance:{now:()=>now},setTimeout:timer,clearTimeout:id=>timers.delete(id),
    playbackOwnsAttachedMedia:()=>attached,bufferRunway:()=>runway,
    playbackContext:()=>({}),clientLog:row=>logs.push(row),streamHasVideo:()=>true,destroyHlsInstance(){}});
  for(const file of ["video-frames.js","prepared-replacement.js","prepared-switch-measurement.js"])
    vm.runInContext(fs.readFileSync(path.join(web,file),"utf8"),ctx,{filename:file});
  ctx.queuePlaybackControlAcknowledgement=()=>{};
  ctx.failPreparedReplacement=(p,s,reason)=>{failed.push(reason);ctx.freePreparedReplacement(p,s);};
  ctx.exposePreparedReplacement=(p,s,v,target,filmMs)=>exposed.push({filmMs,at:now});
  let settled=false,result;
  const start=()=>{ctx.alignPreparedReplacement(player,state,incumbent,spare).then(value=>{settled=true;result=value;});};
  const move=ms=>{if(!incumbent.paused&&!incumbent.seeking&&!incumbent.starved)incumbent.currentTime+=ms*incumbent.playbackRate/1000;
    const running=Math.max(0,Math.min(ms,now+ms-stalledUntil));
    if(!spare.paused&&!spare.seeking)sparePosition+=running*spare.playbackRate/1000;now+=ms;};
  async function advance(ms){
    const end=now+ms;let iterations=0;
    while(true){const entry=[...timers].filter(([,t])=>t.at<=end).sort((a,b)=>a[1].at-b[1].at)[0];
      if(!entry)break;assert.ok(++iterations<10000,"timers remain bounded");
      timers.delete(entry[0]);move(Math.max(0,entry[1].at-now));entry[1].fn();await flush();}
    move(end-now);await flush();
  }
  async function until(predicate,max=6000){const deadline=now+max;
    while(!predicate()&&now<deadline)await advance(Math.min(10,deadline-now));
    assert.ok(predicate(),`condition reached by ${max}ms: ${failed.join("; ")}`);}
  function frame(node,count){const entry=node.callbacks.entries().next().value;
    assert.ok(entry,"the real frame proof owns an armed callback");node.callbacks.delete(entry[0]);
    entry[1](now,{mediaTime:node.currentTime,expectedDisplayTime:now,presentedFrames:count});}
  async function prove({drift=0}={}){
    const frameMs=1000/(24*rate);
    for(let count=1;count<=4;count++){await advance(frameMs);frame(spare,count);
      if(count<4&&incumbent.callbacks.size)frame(incumbent,100+count);
      assert.equal(exposed.length,0,"fewer than three advancing steps or an absent paired frame cannot expose");}
    incumbent.currentTime+=drift;frame(incumbent,100);
  }
  return {ctx,player,state,incumbent,spare,timers,seeks,failed,exposed,logs,start,advance,until,prove,
    unmutes:()=>unmutes,now:()=>now,settled:()=>settled,result:()=>result,runway:value=>{runway=value;},
    detach(){attached=false;},supersede(){player.prepared={sessionId:"new"};},
    teardown(){ctx.freePreparedReplacement(player,state);},
    position(value){sparePosition=value;}};
}

for(const options of [{},{origin:500000},{rate:0.5},{rate:2}])
  test(`native forward seek survives97ms latency and warms before unchanged paired proof ${JSON.stringify(options)}`,async()=>{
    const h=harness(options);h.start();await flush();
    assert.equal(h.seeks.length,1);assert.equal(h.seeks[0].paused,true,"pause precedes asynchronous seek");
    assert.ok(h.seeks[0].wanted>1911.813&&h.seeks[0].wanted<=1913.876-1);
    assert.equal(h.incumbent.pauseCalls,0);assert.equal(h.incumbent.muted,false);
    await h.advance(97);assert.equal(h.spare.readyState,2);assert.equal(h.spare.paused,true);
    assert.equal(h.exposed.length,0);
    await h.until(()=>h.state.overlapPhase==="video"||h.failed.length);
    assert.equal(h.failed.length,0);assert.equal(h.spare.readyState,4);assert.equal(h.spare.paused,false);
    assert.equal(h.seeks.length,1,"one fixed forward aim replaces repeated moving-current seeks");
    await h.prove();assert.equal(h.exposed.length,1);assert.equal(h.failed.length,0);
    assert.equal(h.incumbent.pauseCalls,0);assert.equal(h.incumbent.muted,false);
    assert.equal(h.timers.size,0);assert.equal(h.spare.callbacks.size,0);assert.equal(h.incumbent.callbacks.size,0);
  });

test("native forward alignment caps its lead at the existing3s allowance",async()=>{
  const h=harness({buffer:[[1890,1950]]});h.start();await flush();
  assert.ok(h.seeks[0].wanted-1911.813<=3+1e-9);
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length);assert.equal(h.failed.length,0);
  await h.prove();assert.equal(h.exposed.length,1);
});

for(const buffer of [[[1890,1912.86]],[[1890,1911.7],[1911.9,1920]]])
  test(`native forward alignment refuses insufficient contiguous runway ${JSON.stringify(buffer)}`,async()=>{
    const h=harness({buffer});h.start();await flush();assert.equal(h.seeks.length,0);
    assert.equal(h.failed.length,1);assert.match(h.failed[0],/contiguous buffer/);
    assert.equal(h.exposed.length,0);assert.equal(h.incumbent.pauseCalls,0);assert.equal(h.incumbent.muted,false);
  });

test("forward seek timeout settles without moving incumbent ownership",async()=>{
  const h=harness({neverSeek:true});h.start();await h.advance(1600);
  assert.equal(h.failed.length,1);assert.match(h.failed[0],/seek timed out/);
  assert.equal(h.exposed.length,0);assert.equal(h.incumbent.pauseCalls,0);assert.equal(h.incumbent.muted,false);
  assert.equal(h.timers.size,0);
});

test("stale seeked while the forward seek is still pending cannot expose",async()=>{
  const h=harness({staleSeeked:true});h.start();await h.advance(30);
  assert.equal(h.spare.seeking,true);assert.equal(h.exposed.length,0);
  await h.advance(3000);assert.equal(h.exposed.length,0);assert.equal(h.failed.length,1);
  assert.equal(h.incumbent.muted,false);
});

test("native hold uses the actual seek landing instead of its requested aim",async()=>{
  const h=harness({landingOffset:0.02});h.start();await h.advance(110);
  const landed=h.seeks[0].wanted+0.02;
  assert.ok(Math.abs(h.spare.currentTime-landed)<1e-9);assert.equal(h.spare.paused,true);
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length);
  assert.equal(h.failed.length,0);await h.prove();assert.equal(h.exposed.length,1);
  const resumed=h.logs.find(row=>row.detail==="align_resume");assert.match(resumed.message,new RegExp(`held_at_ms=${Math.round(landed*1000)}`));
});

test("seek latency that spends the forward lead refuses rather than exposing a past frame",async()=>{
  const h=harness({latency:1300,warmAfter:0});h.start();await h.advance(1400);
  assert.equal(h.failed.length,1);assert.match(h.failed[0],/passed held position|deadline/);
  assert.equal(h.exposed.length,0);assert.equal(h.incumbent.muted,false);
});

for(const mutation of ["pause","seek","rate","intent","supersede","detach","teardown"])
  for(const phase of ["seek","hold"])
    test(`${mutation} during native forward ${phase} never exposes`,async()=>{
      const h=harness();h.start();await h.advance(phase==="seek"?20:300);
      if(mutation==="pause"){h.incumbent.paused=true;h.incumbent.emit("pause");}
      if(mutation==="seek"){h.incumbent.seeking=true;h.incumbent.emit("seeking");}
      if(mutation==="rate"){h.incumbent.playbackRate=2;h.incumbent.emit("ratechange");}
      if(mutation==="intent")h.player.wantsPlayback=false;
      if(mutation==="supersede")h.supersede();if(mutation==="detach")h.detach();if(mutation==="teardown")h.teardown();
      await h.advance(4000);
      assert.equal(h.exposed.length,0);assert.equal(h.incumbent.muted,false);
      if(!["supersede","detach","teardown"].includes(mutation))assert.equal(h.failed.length,1);
      else assert.equal(h.failed.length,0);
      assert.equal(h.timers.size,0);assert.equal(h.state.overlapListeners??null,null);
    });

test("successor buffer loss during the warmed native hold refuses the switch",async()=>{
  const h=harness();h.start();await h.advance(300);h.spare.buffered=ranges([]);await h.advance(20);
  assert.equal(h.failed.length,1);assert.match(h.failed[0],/lost held buffer/);assert.equal(h.exposed.length,0);
});

test("incumbent starvation during native hold stays unexposed and reaches the finite bound",async()=>{
  const h=harness();h.start();await h.advance(300);h.runway(0);h.incumbent.starved=true;
  await h.advance(3000);
  assert.equal(h.failed.length,1);assert.match(h.failed[0],/deadline/);assert.equal(h.exposed.length,0);
  assert.equal(h.incumbent.muted,false);assert.equal(h.timers.size,0);
});

test("warming cannot refresh the absolute forward alignment deadline",async()=>{
  const h=harness({warmAfter:5000,landingOffset:0.2});h.start();await h.advance(100);
  h.incumbent.starved=true;await h.advance(2300);
  assert.equal(h.failed.length,1);assert.equal(h.exposed.length,0);
  assert.equal(h.now(),2400);assert.match(h.failed[0],/deadline/);
  await h.advance(3000);assert.equal(h.failed.length,1);assert.equal(h.exposed.length,0,"late warming cannot revive an expired alignment");
});

// The second seek aims ahead by half the 97ms the first lost, capped at half a
// 24 fps frame; at 300ms it still lands 279ms behind, more than the
// decoded-frame step may correct, and is refused.
test("MSE retains its two corrective seeks and residual-drift refusal",async()=>{
  const h=harness({mse:true,latency:[97,300],warmAfter:0});h.start();await h.advance(500);
  assert.equal(h.seeks.length,2);assert.equal(h.seeks[0].wanted,1911.813);
  assert.ok(Math.abs(h.seeks[1].wanted-(1911.813+0.097+1/48))<1e-9);
  assert.equal(h.seeks.every(seek=>seek.paused===false),true);
  assert.equal(h.exposed.length,0);assert.equal(h.failed.length,1);assert.match(h.failed[0],/could not align: attempt=2/);
  assert.equal(h.incumbent.muted,false);
});

test("unchanged decoded proof refuses when proof latency spends the reserved static runway",async()=>{
  const h=harness();h.start();await h.until(()=>h.state.overlapPhase==="video"||h.failed.length);
  assert.equal(h.failed.length,0,"seek and hold alone have succeeded");
  await h.advance(200);
  await h.prove();assert.equal(h.exposed.length,0);assert.equal(h.failed.length,1);
  assert.match(h.failed[0],/lost-alignment/);assert.equal(h.incumbent.muted,false);
});

test("an existing pending native seek does not bypass the new forward seek's real completion",async()=>{
  const h=harness();h.spare.seeking=true;h.start();await h.advance(50);
  assert.equal(h.spare.seeking,true);assert.equal(h.spare.paused,true);assert.equal(h.exposed.length,0);
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length);
  assert.equal(h.failed.length,0);await h.prove();assert.equal(h.exposed.length,1);
});

test("an optional newly published segment can extend buffer while native alignment warms",async()=>{
  const h=harness({growAtWarm:2});h.start();await h.advance(97);
  assert.equal(h.spare.readyState,2);assert.equal(h.spare.buffered.end(0),1913.876);
  await h.advance(150);assert.equal(h.spare.readyState,4);assert.equal(h.spare.buffered.end(0),1915.876);
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length);
  assert.equal(h.failed.length,0);await h.prove();assert.equal(h.exposed.length,1);
});

// The pause viewers saw at the switch: turning the successor's sound on at the
// swap stops its picture and clock for about a third of a second. Its sound now
// starts before the swap, at a volume nobody can hear.
const soundOf=h=>({muted:h.spare.muted,volume:h.spare.volume});
const DEEP=[[1890,1950]];
test("a native successor starts its sound inaudibly before the swap and on the incumbent's frame",async()=>{
  const h=harness({buffer:DEEP,sound:{startMs:300}});h.start();
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,9000);
  assert.equal(h.failed.length,0);
  assert.deepEqual(soundOf(h),{muted:false,volume:0.001});
  assert.equal(h.seeks.length,1,"the usual start-up time needs no second try");
  await h.prove();assert.equal(h.exposed.length,1);
  assert.ok(Math.abs(h.spare.currentTime-h.incumbent.currentTime)<=1/24);
  assert.equal(h.incumbent.muted,false);assert.equal(h.timers.size,0);
});
test("an unusual sound start-up time is measured and corrected once",async()=>{
  const h=harness({buffer:DEEP,sound:{startMs:450}});h.start();
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,14000);
  assert.equal(h.failed.length,0);assert.equal(h.seeks.length,2);
  assert.deepEqual(soundOf(h),{muted:false,volume:0.001});
  await h.prove();assert.equal(h.exposed.length,1);
  assert.ok(Math.abs(h.spare.currentTime-h.incumbent.currentTime)<=1/24);
});
test("a start one audio block off is repeated without distrusting the usual time",async()=>{
  const h=harness({buffer:DEEP,sound:{startMs:[242,300]}});h.start();
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,14000);
  assert.equal(h.failed.length,0);assert.equal(h.seeks.length,2);
  assert.deepEqual(soundOf(h),{muted:false,volume:0.001});
  await h.prove();assert.equal(h.exposed.length,1);
});
for(const [name,sound] of [["a start-up time that keeps changing",{startMs:[600,0,600]}],
  ["a refused audible start",{refused:true}],["a sound that never starts",{startMs:60000}]])
  test(`${name} falls back to the silent start`,async()=>{
    const h=harness({buffer:DEEP,sound});h.start();
    await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,16000);
    assert.equal(h.failed.length,0);assert.deepEqual(soundOf(h),{muted:true,volume:0.8});
    await h.prove();assert.equal(h.exposed.length,1);assert.equal(h.incumbent.muted,false);
  });
for(const [name,sound] of [["a player whose volume cannot be set",{fixedVolume:true,startMs:300}],
  ["an iPhone, which takes a volume back after reporting it",{lateRevert:true,startMs:300}],
  ["a muted viewer",{viewerMuted:true,startMs:300}]])
  test(`${name} never has its hidden successor unmuted`,async()=>{
    const h=harness({buffer:DEEP,sound});
    h.start();await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,9000);
    assert.equal(h.failed.length,0);assert.equal(h.unmutes(),0);
  });
for(const refillMs of [100,350,500])
  for(const [name,sound] of [["refused",{refused:true}],["never within a frame",{startMs:[242,242,242]}],
    ["on time",{startMs:300}]])
    test(`a sound start ${name} survives a ${refillMs} ms refill after each mute change`,async()=>{
      const h=harness({buffer:DEEP,sound:{...sound,refillMs}});h.start();
      await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,20000);
      assert.equal(h.failed.length,0,h.failed.join());assert.equal(h.spare.muted,name!=="on time");
      await h.prove();assert.equal(h.exposed.length,1);
    });
for(const segment of [2,4,6])
  for(const [name,sound] of [["refused",{refused:true}],["never within a frame",{startMs:[242,242,242]}]])
    test(`a sound start ${name} survives a paused player that reloads only ${segment} s`,async()=>{
      const h=harness({buffer:DEEP,sound:{...sound,refillMs:100,segment}});h.start();
      await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,20000);
      assert.equal(h.failed.length,0,h.failed.join());
      await h.prove();assert.equal(h.exposed.length,1);
    });
for(const dropMs of [20,120,200,300])
  for(const [name,sound] of [["refused",{refused:true}],["never within a frame",{startMs:[242,242,242]}]])
    test(`a sound start ${name} survives a buffer dropped ${dropMs} ms after the mute change`,async()=>{
      const h=harness({buffer:DEEP,warmAfter:0,sound:{...sound,refillMs:300,dropMs}});h.start();
      await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,20000);
      assert.equal(h.failed.length,0,h.failed.join());
      await h.prove();assert.equal(h.exposed.length,1);
    });
test("losing the page's media while the volume settles never unmutes the successor",async()=>{
  const h=harness({buffer:DEEP,sound:{startMs:300}});h.start();await h.advance(50);h.detach();
  await h.advance(4000);assert.equal(h.unmutes(),0);assert.equal(h.exposed.length,0);assert.equal(h.timers.size,0);
});
for(const refillMs of [0,350,1000])
  for(const runway of [8,10,12,13,15])
    test(`a draining ${runway} s runway with a ${refillMs} ms refill never costs the switch`,async()=>{
      const h=harness({buffer:DEEP,sound:{startMs:60000,refillMs}});
      const drain=()=>h.runway(runway-h.now()/1000);drain();h.start();
      while(h.state.overlapPhase!=="video"&&!h.failed.length&&h.now()<20000){drain();await h.advance(20);}
      assert.equal(h.failed.length,0,h.failed.join());
    });
test("a short incumbent runway takes the silent start at once",async()=>{
  const h=harness({buffer:DEEP,sound:{startMs:300}});h.runway(8);h.start();
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,9000);
  assert.equal(h.failed.length,0);assert.equal(h.unmutes(),0);
});
test("a preparation deadline too close for a second try takes the silent start at once",async()=>{
  const h=harness({buffer:DEEP,sound:{startMs:300}});
  h.state.deadline={atElapsed:11000,clock:{elapsed:0,sample:()=>h.now()}};h.start();
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,9000);
  assert.equal(h.failed.length,0);assert.equal(h.unmutes(),0);
});
test("runway spent by a missed start is not spent again on another",async()=>{
  const h=harness({buffer:DEEP,sound:{startMs:[242,300]}});h.start();
  await h.until(()=>h.state.overlapPhase==="native-sound-start",9000);h.runway(7);
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,9000);
  assert.equal(h.failed.length,0);assert.equal(h.spare.muted,true);
});
test("a steady sound start waits for the buffer the frame proof requires",async()=>{
  const h=harness({buffer:DEEP,sound:{startMs:300}});h.start();
  await h.until(()=>h.state.overlapPhase==="native-sound-start",9000);
  h.spare.buffered=ranges([[1890,h.spare.currentTime+1.3]]);
  await h.advance(900);assert.equal(h.state.overlapPhase,"native-sound-start");
  h.spare.buffered=ranges(DEEP);
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,9000);
  assert.equal(h.failed.length,0);assert.equal(h.spare.muted,false);
  await h.prove();assert.equal(h.exposed.length,1);
});
test("a start one audio block off at double speed is not taken for an unusual one",async()=>{
  const h=harness({buffer:DEEP,rate:2,sound:{startMs:[242,300]}});h.start();
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,14000);
  assert.equal(h.failed.length,0);assert.equal(h.spare.muted,false);
  assert.equal(h.logs.filter(row=>row.detail==="align_sound").every(row=>/lead_ms=300 /.test(row.message)),true);
});
for(const [name,sound,early] of [["starts its sound early",{startMs:300},true],
  ["whose volume cannot be set is proved at once",{fixedVolume:true},false]])
  test(`a successor already on the incumbent's frame ${name}`,async()=>{
    const h=harness({buffer:DEEP,sound});h.position(1911.813);h.state.state="staging";
    h.ctx.PLAYER.media=null;h.ctx.commitPreparedReplacement(h.player,h.state);await flush();
    if(!early){assert.equal(h.state.overlapPhase,"video");assert.equal(h.seeks.length,0);assert.equal(h.spare.pauseCalls,0);return;}
    await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,9000);
    assert.equal(h.failed.length,0);assert.equal(h.spare.muted,false);assert.equal(h.spare.volume,0.001);
  });
test("too little buffer for an early sound start still allows the silent one",async()=>{
  const h=harness({sound:{startMs:300}});h.start();
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length);
  assert.equal(h.failed.length,0);assert.equal(h.spare.muted,true);
});
test("the buffer WebKit drops when sound is turned on is refilled before the start",async()=>{
  const h=harness({buffer:DEEP,sound:{startMs:300}});h.start();await h.advance(300);
  h.spare.buffered=ranges([]);await h.advance(200);h.spare.buffered=ranges(DEEP);
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,9000);
  assert.equal(h.failed.length,0);assert.deepEqual(soundOf(h),{muted:false,volume:0.001});
});
test("a held player keeping under a second of buffer still starts its sound early",async()=>{
  const h=harness({buffer:DEEP,sound:{startMs:300}});h.start();await h.advance(300);
  h.spare.buffered=ranges([[1890,h.spare.currentTime+0.8]]);
  await h.until(()=>h.state.overlapPhase==="native-sound-start"||h.spare.muted||h.failed.length,9000);
  h.spare.buffered=ranges(DEEP);
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,9000);
  assert.equal(h.failed.length,0);assert.deepEqual(soundOf(h),{muted:false,volume:0.001});
});
test("a buffer still empty at the early start aims again and resumes silently",async()=>{
  const h=harness({buffer:DEEP,sound:{startMs:300}});h.start();await h.advance(300);
  h.spare.buffered=ranges([]);await h.until(()=>h.spare.muted,9000);h.spare.buffered=ranges(DEEP);
  await h.until(()=>h.state.overlapPhase==="video"||h.failed.length,9000);
  assert.equal(h.failed.length,0);assert.equal(h.seeks.length,2,"a fresh aim leaves time to refill");
  await h.prove();assert.equal(h.exposed.length,1);
});
for(const mutation of ["pause","seek","intent","supersede","detach","teardown"])
  test(`${mutation} while the hidden sound starts never exposes`,async()=>{
    const h=harness({buffer:DEEP,sound:{startMs:300}});h.start();
    await h.until(()=>h.state.overlapPhase==="native-sound-start",9000);
    if(mutation==="pause")h.incumbent.paused=true;
    if(mutation==="seek")h.incumbent.seeking=true;
    if(mutation==="intent")h.player.wantsPlayback=false;
    if(mutation==="supersede")h.supersede();if(mutation==="detach")h.detach();if(mutation==="teardown")h.teardown();
    await h.advance(4000);
    assert.equal(h.exposed.length,0);assert.equal(h.incumbent.muted,false);assert.equal(h.timers.size,0);
    assert.equal(h.failed.length,["supersede","detach","teardown"].includes(mutation)?0:1);
  });
