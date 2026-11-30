"use strict";
// The player's one pending-enhancement chip (control `enhancement_status`,
// docs/features/ENHANCEMENT-VISIBILITY-PLAN.md): shown only while an upgrade
// is pending, for the current generation, with its stage timeline behind it.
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

test("a trial says it is not a job, and a declined upgrade shows no chip",()=>{
  const c=ctx();
  const trial=c.playerEnhancementChip({enhancementStatus:c.enhancementStatusFromWire(
    {generation:GEN,stage:"preparing",blocking:{type:"slot_trial"}},GEN)});
  assert.match(trial,/Enhancement · preparing/);
  assert.match(trial,/not a job/);
  assert.doesNotMatch(trial,/View job/);
  const declined=c.enhancementStatusFromWire({generation:GEN,stage:"declined",reason:"no GPU"},GEN);
  assert.equal(c.playerEnhancementChip({enhancementStatus:declined}),"");
  assert.equal(c.playerEnhancementChip({}),"");
});
