"use strict";
// The player's enhancement chip reflects the current generation's pending
// stage or terminal decline.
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

test("a trial names the processing slot and a decline offers its reason",()=>{
  const c=ctx();
  const trial=c.playerEnhancementChip({enhancementStatus:c.enhancementStatusFromWire(
    {generation:GEN,stage:"preparing",blocking:{type:"slot_trial"}},GEN)});
  assert.match(trial,/Enhancement · preparing/);
  assert.match(trial,/not a job/);
  assert.doesNotMatch(trial,/View job/);
  const declined=c.enhancementStatusFromWire({generation:GEN,stage:"declined",reason:"no GPU <available>"},GEN);
  const refusal=c.playerEnhancementChip({enhancementStatus:declined});
  assert.match(refusal,/Enhancement · declined/);
  assert.match(refusal,/no GPU &lt;available>/);
  assert.doesNotMatch(refusal,/enh-ring|class="stages"/);
  assert.equal(c.playerEnhancementChip({}),"");
});

test("a scan without full-layer detail settles the wait in Playback info",()=>{
  const c=ctx();
  const reason="The scan found no consistent full enhancement layer to add picture detail.";
  const wire={generation:GEN,stage:"declined",reason_code:"dv_no_full_layer",reason};
  const preparing={stage:"preparing"};
  const result=c.enhancementStatusFromWire(wire,GEN);
  const status=c.nextEnhancementStatus(preparing,result,null,true,true);
  assert.equal(c.playerEnhancementChip({enhancementStatus:status}),"");
  assert.equal(c.nextEnhancementStatus(preparing,c.enhancementStatusFromWire(wire,"other"),null,true,true),preparing);
  const mel={active:["DYN"],details:[
    {badge:"FEL",active:false,text:"MEL: minimal enhancement layer dropped for Profile 8.1"},
    {badge:"RPU",active:false,text:"RPU: converted to Profile 8.1"},
    {badge:"DYN",active:true,text:"DYN: delivered to the display"}]};
  const skip={generation:GEN,reason};
  const playback=c.enhancementWithProcessingSkip(mel,skip,GEN);
  assert.deepEqual(playback.details,mel.details);
  assert.deepEqual(playback.active,["DYN"]);
  // An inconsistent scan has no MEL classification. Keep its explanation.
  const enhancement={active:["DYN"],details:[
    {badge:"FEL",active:false,text:"FEL: not used for this play"},
    {badge:"DYN",active:true,text:"Dynamic metadata"}]};
  const info=c.enhancementWithProcessingSkip(enhancement,skip,GEN);
  assert.ok(info.details[0].text.endsWith(reason));
  assert.deepEqual(info.active,["DYN"]);
  assert.match(c.playerEnhancementChip({enhancementStatus:{...status,reason_code:"dv_el_pairing_refused"}}),
    /Enhancement · declined/);
});

test("a FEL stage survives omitted receipts until current FEL is applied or declined",()=>{
  const c=ctx();
  const pending=c.enhancementStatusFromWire({generation:GEN,stage:"preparing"},GEN);
  const wrong=c.enhancementStatusFromWire({generation:"stale",stage:"declined"},GEN);
  assert.equal(c.nextEnhancementStatus(pending,wrong,null,true),pending);
  assert.equal(c.nextEnhancementStatus(pending,null,null,true,true),pending);
  assert.equal(c.nextEnhancementStatus(pending,null,{fel_contributed:false},true),pending);

  const decline=c.enhancementStatusFromWire({generation:GEN,stage:"declined",reason:"no GPU"},GEN);
  assert.equal(c.nextEnhancementStatus(pending,decline,null,true),decline);
  assert.equal(c.nextEnhancementStatus(decline,null,null,true),decline);
  assert.equal(c.nextEnhancementStatus(pending,null,{fel_contributed:true},true),null);
  assert.equal(c.nextEnhancementStatus(pending,null,{fel_contributed:false},false),null);
});

test("an omitted accepted stage can retire an expired wait before preparation",()=>{
  const c=ctx();
  for(const stage of ["first_frame","qualifying"]){
    const status=c.enhancementStatusFromWire({generation:GEN,stage},GEN);
    assert.equal(c.nextEnhancementStatus(status,null,null,true),status);
    assert.equal(c.nextEnhancementStatus(status,null,null,true,true),null);
  }
});

test("a wait for capacity reads as preparing with its reason and ends without a stale chip",()=>{
  const c=ctx();
  const reason="other work holds this server's capacity";
  const wait=c.enhancementStatusFromWire({generation:GEN,stage:"preparing",reason_code:"capacity_busy",reason},GEN);
  const chip=c.playerEnhancementChip({enhancementStatus:wait});
  assert.match(chip,/Enhancement · preparing/);
  assert.ok(chip.includes(reason));
  // The server sends no processing_skip with it, so nothing says "not used".
  const enhancement={active:["DYN"],details:[{badge:"FEL",active:false,text:"FEL: not used for this play"}]};
  assert.doesNotMatch(c.enhancementWithProcessingSkip(enhancement,null,GEN).details[0].text,/—/);
  // A trial that starts replaces the reason; a wait that ended is retired.
  const trial=c.enhancementStatusFromWire({generation:GEN,stage:"preparing",blocking:{type:"slot_trial"}},GEN);
  assert.doesNotMatch(c.playerEnhancementChip({enhancementStatus:c.nextEnhancementStatus(wait,trial,null,true,true)}),/enh-reason/);
  assert.equal(c.nextEnhancementStatus(wait,null,null,true),wait,"a failed exchange proves nothing");
  assert.equal(c.nextEnhancementStatus(wait,null,null,true,true),null);
  assert.equal(c.nextEnhancementStatus(trial,null,null,true,true),trial);
});

test("clearing a predecessor's report keeps the chip during an owned enhancement switch",()=>{
  const c=ctx();
  const status=c.enhancementStatusFromWire({generation:GEN,stage:"preparing"},GEN);
  const p={enhancementStatus:status,effectiveProcessing:{fel_contributed:true},processingSkip:{reason:"old"}};
  c.clearEffectiveProcessing(p,true);
  assert.equal(p.effectiveProcessing,null);
  assert.equal(p.processingSkip,null);
  assert.equal(p.enhancementStatus,status);
  assert.match(c.playerEnhancementChip(p),/Enhancement · preparing/);
  c.clearEffectiveProcessing(p);
  assert.equal(c.playerEnhancementChip(p),"");
});

test("a shared enhancement offer that does not bind ends the chip as a decline",()=>{
  const offer=(enhancement,reopens=false)=>{
    const c=ctx();
    c.window=c;
    c.document={getElementById:()=>null};
    c.PlurxPlaybackControl={validPreparation:()=>true};
    c.SHARED_DECISION={successor(){throw new Error("the offer names another source");}};
    for(const name of ["clientLog","playbackContext","raisePlaybackSurface","playbackSurfaceGeneration",
      "fallBackDirectedChange","notifyPlaybackControl","renderPlayerInfo"]) c[name]=()=>{};
    vm.runInContext(fs.readFileSync("crates/plurxd/src/web/player/prepared-replacement.js","utf8"),c);
    const p={fileContext:{source_ref:{kind:"remote"}},controlIntentGeneration:4,
      enhancementStatus:{stage:"preparing",reason:null},enhancementStatusIntent:4};
    c.PLAYER=p;
    if(reopens) c.fallBackDirectedChange=()=>{
      c.clearEffectiveProcessing(p); p.controlIntentGeneration++;
    };
    assert.equal(c.handlePreparedReplacementAction(p,{action_id:"offer",session_id:"successor",enhancement}),null);
    // The settled server omits the stage from here on.
    p.enhancementStatus=c.nextEnhancementStatus(p.enhancementStatus,null,null,true,true);
    return c.playerEnhancementChip(p);
  };
  const declined=offer({active:["FEL"],details:[],requires_effective_processing:true});
  assert.match(declined,/Enhancement · declined/);
  assert.match(declined,/could not be accepted/);
  assert.doesNotMatch(declined,/enh-ring/);
  assert.equal(offer({active:["FEL"],details:[],requires_effective_processing:true},true),"",
    "a refusal that reopens playback leaves the chip to the new attempt");
  assert.match(offer(undefined),/Enhancement · preparing/,"an ordinary offer does not settle the enhancement");
});
