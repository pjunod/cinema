"use strict";
// The player's one pending-enhancement chip (control `enhancement_status`,
// docs/features/ENHANCEMENT-VISIBILITY-PLAN.md) follows the current
// generation through the prepared handoff and shows a decline reason.
const assert=require("node:assert/strict");
const fs=require("node:fs");
const vm=require("node:vm");
const test=require("node:test");
const source=fs.readFileSync("crates/plurxd/src/web/detail/dynamic-range.js","utf8");
function ctx(){
  const c=vm.createContext({console,JSON,
    esc:s=>String(s??"").replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll('"','&quot;')});
  vm.runInContext(source,c);
  return c;
}
const GEN="00000000-0000-0000-0000-000000000003";

test("only a current-generation status with a known stage is kept",()=>{
  const c=ctx();
  const ok={generation:GEN,stage:"qualifying",reason_code:"qualification_pending",
    blocking:{type:"job",kind:"dv_title_scan",file_id:7,job_id:"job-1"}};
  assert.equal(c.enhancementStatusFromWire(ok,GEN).stage,"qualifying");
  assert.equal(c.enhancementStatusFromWire({...ok,generation:"old"},GEN),null);
  assert.equal(c.enhancementStatusFromWire({...ok,stage:"active"},GEN),null);
  assert.equal(c.enhancementStatusFromWire({...ok,reason:" "},GEN),null);
  assert.equal(c.enhancementStatusFromWire(null,GEN),null);
});

test("a qualifying upgrade shows one chip whose timeline names the job",()=>{
  const c=ctx();
  const status=c.enhancementStatusFromWire({generation:GEN,stage:"qualifying",
    blocking:{type:"job",kind:"dv_title_scan",file_id:7,job_id:"job 1"}},GEN);
  const html=c.playerEnhancementChip({enhancementStatus:status});
  assert.match(html,/<summary class="vbadge enh pending"[^>]*>.*Enhancement · qualifying<\/summary>/);
  assert.match(html,/<li class="stg done">.*First frame/);
  assert.match(html,/<li class="stg current">.*Qualifying.*Waiting for the title scan.*<a class="r" href="#\/enhancement-work\/job%201">View job<\/a>/);
  assert.match(html,/<li class="stg todo">.*Preparing/);
  assert.match(html,/<li class="stg todo">.*Active/);
});

test("a trial says it is not a job, and a decline shows its reason without a spinner",()=>{
  const c=ctx();
  const trial=c.playerEnhancementChip({enhancementStatus:c.enhancementStatusFromWire(
    {generation:GEN,stage:"preparing",blocking:{type:"slot_trial"}},GEN)});
  assert.match(trial,/Enhancement · preparing/);
  assert.match(trial,/not a job/);
  assert.doesNotMatch(trial,/View job/);
  const declined=c.enhancementStatusFromWire({generation:GEN,stage:"declined",reason:"no GPU"},GEN);
  const result=c.playerEnhancementChip({enhancementStatus:declined});
  assert.match(result,/Enhancement · declined/);
  assert.match(result,/no GPU/);
  assert.doesNotMatch(result,/enh-ring/);
  assert.equal(c.playerEnhancementChip({}),"");
});

test("a staged upgrade remains visible across the handoff until the successor reports processing",()=>{
  const c=ctx();
  const p={enhancementStatus:{stage:"switching",actionId:"upgrade",sessionId:"successor"}};
  c.clearEffectiveProcessing(p,"upgrade");
  const status=c.updateEnhancementStatus(p.enhancementStatus,null,null,GEN,null);
  assert.match(c.playerEnhancementChip({enhancementStatus:status}),/Enhancement · switching/);
  assert.equal(c.updateEnhancementStatus(status,null,null,GEN,true),null);
  c.clearEffectiveProcessing(p);
  assert.equal(p.enhancementStatus,null,"a new attach or seek clears the old attempt");
});

test("an absent stage keeps a known attempt and an explicit skip supplies a persistent decline",()=>{
  const c=ctx();
  const pending={stage:"preparing",reason:null};
  assert.equal(c.updateEnhancementStatus(pending,null,null,GEN,null),pending);
  const skip={reason:"The available GPU could not sustain this rendition."};
  const declined=c.updateEnhancementStatus(pending,null,skip,GEN,null);
  assert.equal(declined.stage,"declined");
  assert.equal(c.updateEnhancementStatus(declined,null,null,GEN,null),declined);
  assert.match(c.playerEnhancementChip({enhancementStatus:declined}),/could not sustain/);
});

test("only the enhancement's own failed handoff makes its pill show a decline",()=>{
  const c=ctx();
  c.renderPlayerInfo=()=>{};
  c.notifyPlaybackControl=()=>{};
  vm.runInContext(fs.readFileSync("crates/plurxd/src/web/player/prepared-replacement.js","utf8"),c);
  const p={enhancementStatus:{stage:"switching",actionId:"upgrade"}};
  c.PLAYER=p;
  c.queuePlaybackControlAcknowledgement(p,"older","failed");
  assert.equal(p.enhancementStatus.stage,"switching");
  c.queuePlaybackControlAcknowledgement(p,"upgrade","failed");
  assert.match(c.playerEnhancementChip(p),/Enhancement · declined/);
  assert.match(c.playerEnhancementChip(p),/could not take over/);
});
