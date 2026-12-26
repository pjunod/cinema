"use strict";
// A version's media facts as labelled values, and the Picture row for the
// device that is asking (docs/features/ENHANCEMENT-VISIBILITY-PLAN.md). The
// title page names no other device and never strings facts together with
// dots; the Picture row's words are the server's `picture`, shown as sent.
const assert=require("node:assert/strict");
const fs=require("node:fs");
const vm=require("node:vm");
const test=require("node:test");
const trackSource=fs.readFileSync("crates/plurxd/src/web/detail/track-facts.js","utf8");
function ctx(){
  const c=vm.createContext({console,JSON,
    esc:s=>String(s??"").replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll('"','&quot;')});
  vm.runInContext(trackSource,c);
  return c;
}
const P7_FEL={dv_profile:7,dv_el_present:true,dv_el_kind:"fel",dv_bl_compat_id:6,dv_level:6};

test("the Dolby Vision row names profile, layers and FEL as labelled values",()=>{
  const c=ctx();
  const html=c.factCells(c.dvFactCells(P7_FEL));
  assert.match(html,/<span class="fact dv"><span class="fv">Profile 7<\/span><span class="fl">profile<\/span><\/span>/);
  assert.match(html,/<span class="fv">Dual layer<\/span><span class="fl">layers<\/span>/);
  assert.match(html,/<span class="fv">FEL<\/span><span class="fl">full enhancement<\/span>/);
  assert.match(html,/<span class="fv">HDR10<\/span><span class="fl">base layer<\/span>/);
  assert.doesNotMatch(html,/ · /,"no dot-separated strings");
  const unscanned=c.factCells(c.dvFactCells({...P7_FEL,dv_el_kind:null}));
  assert.match(unscanned,/<span class="fv">Not yet scanned<\/span><span class="fl">enhancement layer<\/span>/);
  assert.equal(c.dvFactCells({}),null);
});

test("unknown facts are left out rather than shown as dashes",()=>{
  const c=ctx();
  assert.equal(c.factCells([[null,"codec"],["","size"]]),"—");
  assert.doesNotMatch(c.factCells([["HEVC","codec"],[null,"depth"]]),/depth/);
});

test("the Picture row shows what plays now, what is next, and Prepare under it",()=>{
  const c=ctx();
  const html=c.pictureRowHtml("42",{now:"Dolby Vision 8.1",next:"Full FEL after a title scan",
    state:"can_prepare",action:"prepare",stages:[
      {id:"title_scan",label:"Title scan",state:"todo",detail:"Not queued"},
      {id:"qualify_fel",label:"Qualify the FEL",state:"todo"},
      {id:"ready",label:"Ready",state:"todo"}]});
  assert.match(html,/<details class="pic"><summary><span class="pic-now">Dolby Vision 8\.1<\/span>/);
  assert.match(html,/<span class="pic-dot wait" aria-hidden="true"><\/span>Full FEL after a title scan/);
  assert.match(html,/<\/details><button class="link pic-act" onclick='preparePicture\(&quot;42&quot;,this\)'>Prepare<\/button>$/);
  assert.equal((html.match(/<li class="stg todo">/g)||[]).length,3);
});

test("a title whose FEL was refused says it stays, with no dot, no Prepare and no pending stage",()=>{
  const html=ctx().pictureRowHtml("42",{now:"Dolby Vision 8.1",
    next:"Stays at Dolby Vision 8.1: full FEL adds less than re-encoding loses",state:"none",stages:[
      {id:"title_scan",label:"Title scan",state:"done"},
      {id:"qualify_fel",label:"Qualify the FEL",state:"done",detail:"Measured: adds less than re-encoding loses"}]});
  assert.match(html,/<span class="pic-next">Stays at Dolby Vision 8\.1: full FEL adds less than re-encoding loses<\/span>/);
  assert.doesNotMatch(html,/pic-dot|pic-act|stg todo|stg current/);
  assert.equal((html.match(/<li class="stg done">/g)||[]).length,2);
});

test("a stage that is a job links to it, and a plain row has no disclosure",()=>{
  const c=ctx();
  const preparing=c.pictureRowHtml("7",{now:"Dolby Vision 8.1",next:"Preparing Full FEL · title scan queued",
    state:"preparing",stages:[{id:"title_scan",label:"Title scan",state:"current",detail:"Queued",job_id:"job 1"}]});
  assert.match(preparing,/<li class="stg current">.*<a class="r" href="#\/enhancement-work\/job%201">View job<\/a><\/li>/);
  assert.doesNotMatch(preparing,/Prepare</);
  const plain=c.pictureRowHtml("7",{now:"HDR10",state:"none"});
  assert.equal(plain,'<div class="pic"><span class="pic-now">HDR10</span></div>');
});

test("the job view shows stages and renders only the server-authorized admin actions",()=>{
  const c=ctx();
  const work={job_id:"j1",title:"Dolby Vision title scan",state:"running",item:{id:"5",title:"Example Film"},
    stages:[{id:"requested",label:"Requested",state:"done"},{id:"queued",label:"Queued",state:"done"},
      {id:"running",label:"Running",state:"current",detail:"Attempt 1 of 3"},{id:"recorded",label:"Recorded",state:"todo"}],
    unlocks:"FEL qualification",fallback:"Playback keeps the ordinary picture",admin:null};
  const viewer=c.enhancementWorkHtml(work);
  assert.match(viewer,/<h1>Dolby Vision title scan<\/h1>/);
  assert.match(viewer,/<li class="stg current">.*Running<span class="d">Attempt 1 of 3<\/span>/);
  assert.match(viewer,/<dt>If it fails<\/dt><dd>Playback keeps the ordinary picture<\/dd>/);
  assert.doesNotMatch(viewer,/Prioritize|Cancel job|<dt>Node/);
  const admin=c.enhancementWorkHtml({...work,admin:{node_id:"lab2",cancellable:true}});
  assert.match(admin,/<dt>Node<\/dt><dd>lab2<\/dd>/);
  assert.match(admin,/Cancel job/);
  assert.doesNotMatch(admin,/Prioritize/);
  const queued=c.enhancementWorkHtml({...work,state:"queued",admin:{cancellable:true,prioritizable:true}});
  assert.match(queued,/>Prioritize<\/button>/);
});

test("admin job actions use their registered endpoints",async()=>{
  const c=ctx();
  const calls=[];
  c.api=async (route,request)=>calls.push([route,request.method]);
  c.toast=()=>{};
  c.location={hash:"#/activity"};
  await c.changeEnhancementWork("job/42","prioritize",{disabled:false});
  await c.changeEnhancementWork("job/42","cancel",{disabled:false});
  const unsupported={disabled:false};
  await c.changeEnhancementWork("job/42","retry",unsupported);
  assert.deepEqual(calls,[
    ["/cluster/jobs/job%2F42/prioritize","POST"],
    ["/cluster/jobs/job%2F42/cancel","POST"],
  ]);
  assert.equal(unsupported.disabled,false);
});
