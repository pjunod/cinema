'use strict';
// 2026-12-31, "Avatar: Fire and Ash" in Chrome: a jump was refused, the film
// went on, and "Preparing the stream…" stayed over it for good. The refused
// attempt had taken the player's name, so nothing could retire its own message
// and the attached picture's samples no longer reached the presenter.
const {test}=require('node:test'),assert=require('node:assert/strict'),vm=require('node:vm');
const fs=require('node:fs'),path=require('node:path');
const PlaybackPolicy=require('../../crates/plurxd/src/web/playback-policy.js');
const player=name=>fs.readFileSync(path.join(__dirname,'../../crates/plurxd/src/web/player',name),'utf8');
function shipped(file,name){
  const text=player(file);let at=text.indexOf(`async function ${name}(`);if(at<0)at=text.indexOf(`function ${name}(`);
  assert.ok(at>=0,name);return text.slice(at,text.indexOf('\n}',at)+2);
}
function harness(){
  let now=0;const video={paused:false},opens=[],logs=[];
  const p={attemptId:null,method:'transcode',fileId:7,controlSeek:null,curSub:-1,burnedSub:null,
    controlIntentGeneration:1};
  const nothing=()=>{};
  const c=vm.createContext({PlaybackPolicy,PLAYER:p,ATTEMPT_SEQ:0,AUTH_GENERATION:0,console,
    performance:{now:()=>now},document:{getElementById:()=>video},window:{},
    clearEffectiveProcessing:nothing,notifyPlaybackControl:nothing,toast:nothing,cancelPendingSeek:nothing,
    showSessionOpenFailure:()=>false,playbackFileContextForPlayer:()=>({source_ref:{kind:'shared'}}),
    positionForPlaybackIntent:()=>6642,selectedAudioIndex:()=>0,transcodeOpts:()=>({}),
    playbackChangeRecipeKey:()=>'recipe',streamGeneration:()=>({live:()=>true}),
    beginPlaybackPreparation:()=>({run:open=>open(),finish:nothing}),
    openSessionRetryingNotYet:()=>new Promise((resolve,reject)=>opens.push({resolve,reject})),
    playbackCaptionAttachmentPositionReady:nothing});
  vm.runInContext(player('surface.js'),c);
  vm.runInContext('renderPlaybackSurface=()=>{};',c);c.recordPlaybackSurfaceLog=entry=>logs.push(entry);
  for(const [file,name] of [['measurements.js','newAttempt'],['decode-margin.js','beginPlaybackMediaAttachment'],
    ['decode-tiers.js','requestPlaybackMediaChange'],['decode-tiers.js','executePlaybackMediaChange']])
    vm.runInContext(shipped(file,name),c);
  const surface=()=>vm.runInContext('PLAYBACK_SURFACE',c);
  const sample=presenting=>c.playbackSurfaceStep({presenting,attached:c.playbackSurfaceGeneration(p)});
  c.newAttempt('cold-start');c.beginPlaybackMediaAttachment(p);sample(true);
  return {c,p,opens,logs,surface,sample,advance(ms){now+=ms;},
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
  h.sample(false);
  assert.equal(h.surface().state.presenting,false,'a real stall of the attached film is seen again');
});

test('a second jump over a pending one leaves no message of either once refused',async()=>{
  const h=harness(),attached=h.p.attemptId;
  const first=h.seek(1),second=h.seek(2);
  h.opens[1].reject(refusal());await second;
  h.opens[0].reject(refusal());await first;
  assert.deepEqual(h.surface().state.faults.map(fault=>[fault.source,fault.intent]),[['change_failed',2]]);
  assert.equal(h.p.attemptId,attached);
});
