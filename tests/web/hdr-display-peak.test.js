"use strict";
const assert=require("node:assert/strict"),fs=require("node:fs"),vm=require("node:vm"),{test}=require("node:test"),acorn=require("../vendor/acorn.js");
const root="crates/plurxd/src/web/";
function declaration(file,name){
  const source=fs.readFileSync(root+file,"utf8");
  const node=acorn.parse(source,{ecmaVersion:"latest"}).body.find(n=>n.type==="FunctionDeclaration"&&n.id.name===name);
  assert.ok(node,name);return source.slice(node.start,node.end);
}
function harness(initial){
  const values=new Map(initial==null?[]:[["plurx.hdrDisplayPeak",String(initial)]]),requests=[];
  const ctx=vm.createContext({values,requests,console,localStorage:{getItem:k=>values.get(k)??null,setItem:(k,v)=>values.set(k,v),removeItem:k=>values.delete(k)},document:{getElementById:()=>({textContent:""})},toast:()=>{}});
  vm.runInContext(`const PLAY_CAPS={},SERVER={};
    function browserAudioSinks(){return [];}function browserOutputChannelsCached(){return null;}
    function capsDocument(){return {v:2,display:{hdr:true,dolby_vision:false},video:[]};}
    function decodeLimits(){return [];}function measuredPresentationTarget(){return null;}
    function qualityForce(){return "auto";}function prePlaySelectionQuery(){return "";}function playbackFileContext(){return {source_ref:{kind:"local"}};}
    function playbackFileQueryFromLegacy(){return {};}function playbackFileApiPath(){return "/decision";}
    async function api(path,options){requests.push(options.body.caps);return {};}
    `+[declaration("player/decode-tiers.js","hdrDisplayPeakCaps"),declaration("player/decode-tiers.js","currentCapsDocument"),declaration("player/decode-tiers.js","decideForPlay"),declaration("pages/settings-playback.js","saveHdrDisplayPeak"),declaration("detail/preplay-selection.js","askDecision")].join("\n")+`
    this.h={caps:currentCapsDocument,save:saveHdrDisplayPeak,decision:askDecision,fullDecision:decideForPlay};`,ctx);
  return {...ctx.h,values,requests,ctx};
}
test("browser Auto and malformed storage preserve Unknown rather than infer nits",()=>{
  for(const value of [null,"auto","garbage","0","700","5001","Infinity","NaN","1600.5"]){
    const h=harness(value),display=h.caps().display;
    assert.equal(display.max_nits,undefined);assert.equal(display.peak_source,undefined);
  }
});
test("viewer presets persist locally and the next decision reports their provenance",async()=>{
  const h=harness();
  for(const value of [400,500,600,800,1000,1400,1600,2000,2500,3000,4000,5000]){
    h.save({value:String(value)});const d=await h.decision(1,"auto",null);
    assert.equal(d._capsSnapshot.display.max_nits,value);
    assert.equal(h.requests.at(-1).display.peak_source,"viewer");
  }
  h.save({value:"auto"});assert.equal(h.caps().display.max_nits,undefined);
});
test("incumbent re-decisions retain admitted peak including Unknown while new playback changes",async()=>{
  for(const value of [null,600]){
    const h=harness(value),first=await h.decision(1,"auto",null),incumbent={capsSnapshot:first._capsSnapshot};
    h.save({value:"1600"});
    const successor=await h.decision(1,"auto",null,null,incumbent);
    assert.equal(successor._capsSnapshot.display.max_nits,value??undefined);
    assert.equal(successor._capsSnapshot.display.peak_source,value==null?undefined:"viewer");
    assert.equal((await h.decision(1,"auto",null))._capsSnapshot.display.max_nits,1600);
  }
});
test("blocked browser storage stays Unknown and reports a failed save",()=>{
  const h=harness();vm.runInContext('localStorage.getItem=()=>{throw new Error("blocked")};localStorage.setItem=()=>{throw new Error("blocked")}',h.ctx);
  assert.equal(h.caps().display.max_nits,undefined);const control={value:"1000"};h.save(control);assert.equal(control.value,"auto");
});
test("comparison clip is an embedded hvc1 MP4 with BT2020 PQ limited-range nclx tags",()=>{
  const source=fs.readFileSync(root+"pages/settings-playback.js","utf8"),match=source.match(/const HDR_PEAK_PATTERN_URI="data:video\/mp4;base64,([A-Za-z0-9+/=]+)";/);
  assert.ok(match);const bytes=Buffer.from(match[1],"base64");assert.ok(bytes.length<20000);
  assert.equal(bytes.toString("ascii",4,8),"ftyp");assert.ok(bytes.includes(Buffer.from("hvc1")));
  const at=bytes.indexOf(Buffer.from("nclx"));assert.ok(at>0);
  assert.equal(bytes.readUInt16BE(at+4),9);assert.equal(bytes.readUInt16BE(at+6),16);assert.equal(bytes.readUInt16BE(at+8),9);assert.equal(bytes[at+10]&128,0);
});
test("comparison labels match the generator's steps, include 2500 and 3000, and fit the embedded clip",()=>{
  const numbers=text=>text.split(",").map(value=>Number(value.trim()));
  const page=fs.readFileSync(root+"pages/settings-playback.js","utf8");
  const labels=numbers(page.match(/class="hdr-peak-labels">\$\{\[([\d,]+)\]\.map\(/)[1]);
  const steps=numbers(fs.readFileSync("scripts/generate-hdr-peak-pattern","utf8").match(/^STEPS = \(([^)]+)\)$/m)[1]);
  assert.deepEqual(labels,steps);
  // The generator draws 128 pixels per step; the coded width shows how many steps the embedded clip holds.
  const bytes=Buffer.from(page.match(/HDR_PEAK_PATTERN_URI="data:video\/mp4;base64,([^"]+)"/)[1],"base64");
  assert.equal(bytes.readUInt16BE(bytes.indexOf(Buffer.from("hvc1\0\0\0\0\0\0"))+28),128*steps.length);
  // Regenerated clip: update this hash together with STEPS and the documented code values.
  assert.equal(require("node:crypto").createHash("sha256").update(bytes).digest("hex"),"582008e21fc83b504919ff59b33f50fa560831dba952d0029e45a5c86856f066");
  assert.deepEqual(steps,[100,200,400,600,1000,1600,2000,2500,3000,4000]);
  // A table would be restacked by the phone settings layout and slide off its columns.
  assert.match(fs.readFileSync(root+"app.css","utf8"),/\.hdr-peak-labels\{[^}]*grid-auto-columns:minmax\(0,1fr\)/);
});

test("full-play quality reload passes its captured peak to the decision",async()=>{
  const h=harness(600),captured={capsSnapshot:h.caps()};h.save({value:"1600"});
  const result=await h.fullDecision({fileId:1,peakIncumbent:captured,selection:{},sessionAudioOffset:0,
    preparation:{run:fn=>fn(null)},openIsCurrent:()=>true,failPreparation:error=>{throw error;}});
  assert.equal(result.decision._capsSnapshot.display.max_nits,600);
});


test("same-title display peak freezes while open and refreshes after Close",async()=>{
  for(const value of [null,600]){
    const h=harness(value),first=await h.decision(1,"auto",null);
    const video=[{codec:"hevc",profiles:["main10"],present:["sdr","pq"]}];
    first._capsSnapshot.video=video;
    h.ctx.incumbent={fileId:1,capsSnapshot:first._capsSnapshot};
    vm.runInContext(`let PLAYER=incumbent,PENDING_DEFAULT_SUB_OFF=false;
      const modal={open:true,classList:{contains:()=>modal.open,remove:()=>{modal.open=false;}}};
      document.getElementById=id=>id==="modal"?modal:{};
      const performance={now:()=>0},PlaybackPolicy={bandwidthSeedBps:()=>null};
      function takePlaybackAttemptReason(){return null;}
      function playbackFileContextForPlayer(player){return player.fileId;}
      function playbackFileKey(file){return file;}
      function playbackSelection(){return {};}
      function wirePlayer(){}function watchPrepare(){return null;}
      `+declaration("core/file-context.js","samePlaybackFile")+"\n"+
      declaration("player/decode-tiers.js","capturePlayInputs")+`
      this.capture=()=>capturePlayInputs(1,{},null);
      this.closePresentation=()=>modal.classList.remove("open");
      this.captureRetry=peakIncumbent=>capturePlayInputs(1,{}, {peakIncumbent});`,h.ctx);
    h.save({value:"1600"});
    const decide=inputs=>h.fullDecision({...inputs,fileId:1,
      preparation:{run:fn=>fn(null)},openIsCurrent:()=>true,failPreparation:error=>{throw error;}});
    const activeInputs=h.ctx.capture();
    assert.deepEqual(activeInputs.peakIncumbent.capsSnapshot.video,video);
    const active=await decide(activeInputs);
    assert.equal(active.decision._capsSnapshot.display.max_nits,value??undefined);
    assert.equal(active.decision._capsSnapshot.display.peak_source,value==null?undefined:"viewer");
    // Close removes the modal's open state while deliberately retaining PLAYER
    // and its file identity/caps. Reopening this title is a new presentation.
    h.ctx.closePresentation();
    const closedInputs=h.ctx.capture();
    assert.equal(closedInputs.peakIncumbent,null);
    const reopened=await decide(closedInputs);
    assert.equal(reopened.decision._capsSnapshot.display.max_nits,1600);
    assert.equal(reopened.decision._capsSnapshot.display.peak_source,"viewer");
    const retry=await decide(h.ctx.captureRetry(activeInputs.peakIncumbent));
    assert.equal(retry.decision._capsSnapshot.display.max_nits,value??undefined);
  }
});

test("a learned-limit transcode keeps the replaced decision's source-video range for a later Original",async()=>{
  const h=harness();
  vm.runInContext(`const DECODE_LIMIT_TTL_MS=1,DECODE_LIMIT_RETEST_MS=1;
    const PlaybackPolicy={learnedDecodeLimitAction:()=>({action:"apply",limit:{}}),
      learnedDecodeLimitView:()=>({reason:"learned"})};
    function playQuality(){return "auto";}function clientLog(){}function decodeLimitLabel(){return "";}
    const answers=[{method:"direct_play",delivered_dynamic_range:"hdr10",source:{hdr:"dolby_vision"}},
      {method:"transcode",delivered_dynamic_range:"sdr",reasons:[]}];
    api=async(path,options)=>{requests.push(options.body.caps);return answers.shift();};`,h.ctx);
  const {decision}=await h.fullDecision({fileId:1,selection:{},sessionAudioOffset:0,
    preparation:{run:fn=>fn(null)},openIsCurrent:()=>true,failPreparation:error=>{throw error;}});
  assert.equal(decision.method,"transcode");
  assert.equal(decision._sourceVideoRange,"hdr10",
    "the server already said what the unchanged source delivers; Original must not lose it");
});

test("the native helper and every client use exactly the server's display targets",()=>{
  const list=(file,pattern)=>{
    const match=fs.readFileSync(file,"utf8").match(pattern);
    assert.ok(match,`${file}: ${pattern}`);return match[1].match(/\d+/g).map(Number);
  };
  const server=list("crates/plurx-core/src/transcode/dv_processing/display_target.rs",/DISPLAY_TARGET_BUCKETS: \[u32; \d+\] = \[([^\]]+)\]/);
  assert.ok(server.includes(3000));
  assert.deepEqual(server,[...server].sort((a,b)=>a-b));
  const copies={
    "web menu":list(root+"pages/settings-playback.js",/\["auto","Auto \(unknown\)"\],\.\.\.\[([\d,]+)\]/),
    "web save":list(root+"pages/settings-playback.js",/\["auto",("400"[^\]]*)\]\.includes/),
    "web caps":list(root+"player/decode-tiers.js",/\[([\d,]+)\]\.includes\(peak\)/),
    "web report":list(root+"detail/dynamic-range.js",/sdr\?\[100\]:\[([\d,]+)\]/),
    "linux report":list("clients/linux-player/plurx_player/badges.py",/HDR_DISPLAY_TARGETS = \(([^)]+)\)/),
  };
  // The helper refuses a policy whose target it does not list; 100 is its SDR target.
  const helper=list("tools/dv_processing/display_target.h",/buckets\[\] = \{([^}]+)\}/);
  assert.deepEqual(helper,[100,...server],"native helper");
  for(const [name,values] of Object.entries(copies))assert.deepEqual(values,server,name);
  // Android and Apple build their report check from the same enum as the menu.
  const kotlin=fs.readFileSync("clients/android/app/src/main/java/tv/plurx/app/data/ViewerPreferences.kt","utf8");
  assert.deepEqual([...kotlin.matchAll(/\bN(\d+)\("\1", "\1 nits", \1\)/g)].map(m=>Number(m[1])),server,"android");
  const swift=fs.readFileSync("clients/apple/Sources/Models.swift","utf8");
  assert.deepEqual([...swift.matchAll(/case nits(\d+) = "\1"/g)].map(m=>Number(m[1])),server,"apple");
});
