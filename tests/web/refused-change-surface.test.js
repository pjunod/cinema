'use strict';
// 2026-12-31, "Avatar: Fire and Ash" in Chrome: a jump was refused, the film
// went on, and "Preparing the stream…" stayed over it for good. The refused
// attempt had taken the player's name, so nothing could retire its own message.
const {test}=require('node:test'),assert=require('node:assert/strict'),vm=require('node:vm');
const fs=require('node:fs'),path=require('node:path');
const PlaybackPolicy=require('../../crates/plurxd/src/web/playback-policy.js');
const player=name=>fs.readFileSync(path.join(__dirname,'../../crates/plurxd/src/web/player',name),'utf8');
function shipped(file,name){
  const text=player(file);let at=text.indexOf(`async function ${name}(`);if(at<0)at=text.indexOf(`function ${name}(`);
  assert.ok(at>=0,name);return text.slice(at,text.indexOf('\n}',at)+2);
}
function harness({openFailure=()=>false}={}){
  let now=0;const video={paused:false,classList:{contains:()=>true}},opens=[],logs=[];
  const p={attemptId:null,method:'transcode',fileId:7,controlSeek:null,curSub:-1,burnedSub:null,
    controlIntentGeneration:1};
  const nothing=()=>{};
  const c=vm.createContext({PlaybackPolicy,PLAYER:p,ATTEMPT_SEQ:0,AUTH_GENERATION:0,console,
    performance:{now:()=>now},document:{getElementById:()=>video},window:{},
    clearEffectiveProcessing:nothing,notifyPlaybackControl:nothing,toast:nothing,cancelPendingSeek:nothing,
    showSessionOpenFailure:openFailure,playbackFileContextForPlayer:()=>({source_ref:{kind:'shared'}}),
    positionForPlaybackIntent:()=>6642,selectedAudioIndex:()=>0,transcodeOpts:()=>({}),
    playbackChangeRecipeKey:()=>'recipe',streamGeneration:()=>({live:()=>true}),
    beginPlaybackPreparation:()=>({run:open=>open(),finish:nothing}),
    openSessionRetryingNotYet:()=>new Promise((resolve,reject)=>opens.push({resolve,reject})),
    playbackCaptionAttachmentPositionReady:nothing,finishPlaybackSeekTelemetry:nothing,
    pausePlaybackInternally:()=>{video.paused=true;},stopPlayerTimers:nothing,clientLog:nothing,
    playbackContext:()=>({}),STREAM_FAILURE:null});
  vm.runInContext(player('surface.js'),c);
  vm.runInContext('renderPlaybackSurface=()=>{};',c);c.recordPlaybackSurfaceLog=entry=>logs.push(entry);
  for(const [file,name] of [['measurements.js','newAttempt'],['decode-margin.js','beginPlaybackMediaAttachment'],
    ['decode-tiers.js','requestPlaybackMediaChange'],['decode-tiers.js','executePlaybackMediaChange'],
    ['measurements.js','showStallRecoveryFailure']])
    vm.runInContext(shipped(file,name),c);
  const surface=()=>vm.runInContext('PLAYBACK_SURFACE',c);
  const sample=presenting=>c.playbackSurfaceStep({presenting,attached:c.playbackSurfaceGeneration(p)});
  c.newAttempt('cold-start');c.beginPlaybackMediaAttachment(p);sample(true);
  return {c,p,video,opens,logs,surface,sample,advance(ms){now+=ms;},
    seek(sequence){p.controlSeek={sequence};return c.requestPlaybackMediaChange(p,{method:'transcode',reason:'seek'});}};
}
const refusal=()=>Object.assign(new Error('refused'),{status:503});

test('a refused jump takes its "Preparing" message with it and leaves the picture its own name',async()=>{
  const h=harness(),attached=h.p.attemptId;
  const jump=h.seek(1);
  assert.equal(h.surface().state.faults[0].source,'client_preparing');
  assert.notEqual(h.p.attemptId,attached);
  h.opens[0].reject(refusal());await jump;
  assert.deepEqual(h.surface().state.faults.map(fault=>fault.source),['change_failed'],'only the refusal is left to say');
  assert.ok(h.logs.some(entry=>entry.event==='surface_cleared'&&entry.source==='client_preparing'));
  assert.equal(h.p.attemptId,attached);assert.equal(h.p.attemptReason,'cold-start');
  assert.equal(h.surface().state.presenting,true,'the film never stopped');
});

test('a second jump over a pending one leaves no message of either once refused',async()=>{
  const h=harness(),attached=h.p.attemptId;
  const first=h.seek(1),second=h.seek(2);
  h.opens[1].reject(refusal());await second;
  h.opens[0].reject(refusal());await first;
  assert.deepEqual(h.surface().state.faults.map(fault=>[fault.source,fault.intent]),[['change_failed',2]]);
  assert.equal(h.p.attemptId,attached);
});

test('a jump refused because access ended says so over the stopped player',async()=>{
  const h=harness();
  vm.runInContext(shipped('player.js','showSessionOpenFailure'),h.c);
  h.c.currentStreamFailureOverlay=()=>({title:'Access ended.',detail:'Not yours any more.',retryable:false});
  const jump=h.seek(1);
  h.opens[0].reject(Object.assign(refusal(),{status:403,streamFailure:{status:403,code:'forbidden'}}));await jump;
  assert.equal(h.video.paused,true);
  const drawn=h.surface().surface;
  assert.equal(drawn.title,'Access ended.','a stopped player has not recovered');
  assert.equal(drawn.kind,'blocking');
});

test('a retry refused over a player that had stopped keeps its Try again',async()=>{
  const h=harness();
  h.c.showStallRecoveryFailure('first');
  assert.equal(h.surface().surface.kind,'blocking');
  h.c.playbackSurfaceStep({user_action:'retry'});
  const retry=h.seek(1);assert.equal(h.surface().surface.source,'client_preparing');
  h.opens[0].reject(refusal());await retry;
  h.advance(60_000);h.c.playbackSurfaceStep({tick:true});
  const drawn=h.surface().surface;
  assert.equal(drawn.title,'Playback could not reconnect.');
  assert.deepEqual([...drawn.actions],['retry']);
  assert.deepEqual(h.surface().state.faults.map(fault=>fault.source),['change_failed']);
});

test('an open refused over a film that is still playing takes its "Preparing" message with it',()=>{
  const h=harness(),{c,p}=h,attached=p.attemptId;
  Object.assign(p,{started:true,fileId:7});
  const noop=()=>{};
  Object.assign(c,{WATCH_CLOSE_PROMISE:null,PENDING_LIBRARY_CHANNEL_PLAYBACK:null,play:noop,
    PLAY_OPEN_GATE:{begin:()=>({}),current:()=>true},cancelNextEpisodePreparation:noop,
    samePlaybackFile:(player,id)=>player?.fileId===id,playbackSelection:()=>null,
    rememberPlaybackTransportIntent:noop});
  vm.runInContext(shipped('decode-tiers.js','beginPlayAttempt'),c);
  const attempt=c.beginPlayAttempt(8,'Next',0,1000,{},undefined,undefined,undefined);
  // The replacement names itself and says it is preparing, then is refused.
  c.PLAYER={fileId:8,controlSeek:{sequence:4,targetMs:0},preplay:null};
  c.newAttempt('cold-start');
  c.raisePlaybackSurface('client_preparing',{context:'start',title:'Preparing the stream…',intent:4});
  attempt.failPreparation(refusal(),{});
  assert.equal(c.PLAYER,p);assert.equal(p.attemptId,attached);
  assert.ok(!h.surface().state.faults.some(fault=>fault.source==='client_preparing'));
});
