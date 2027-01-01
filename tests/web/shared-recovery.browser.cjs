"use strict";
// Exercise the shipped control, Auto and media owners in a browser. Only the
// receiver, film clock and decoder are synthetic.
const {test,after}=require("node:test");
const assert=require("node:assert/strict");
const path=require("node:path");
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright");
const web=path.resolve(__dirname,"../../crates/plurxd/src/web");
const browser=chromium.launch({executablePath:process.env.PLURX_TEST_CHROME});
after(async()=>{await (await browser).close();});

// Capture the real surface over the spec's synthetic buffered picture.
// Timing, colour and progress labels belong to the fixture. The shipped
// player scripts and app.css render the entire outage notice.
async function recoveryProof(page,theme){
  const directory=process.env.SPR_SCREENSHOTS;
  const fixture=path.join(process.env.SPR_SPEC||
    path.resolve(web,"../../../../docs/mockups/shared-playback-refinement"),"screens");
  const spec=await (await browser).newPage();
  try{
    const ref=path.join(fixture,"src","06-player-"+theme+".html");
    const html=require("node:fs").readFileSync(ref,"utf8");
    await spec.setViewportSize({width:1160,height:1200});
    await spec.setContent(html);
    const panel=spec.locator(".player").first();
    const actual=page.locator("#player");
    const box=await panel.boundingBox();
    await page.setViewportSize({width:Math.ceil(box.width),height:Math.ceil(box.height)});
    const still=await panel.evaluate(p=>{
      const layer=getComputedStyle(p);
      const track=p.querySelector(".bar");
      return {color:layer.color,background:layer.backgroundImage,font:layer.fontFamily,
        width:p.getBoundingClientRect().width,height:p.getBoundingClientRect().height,
        controls:[track,track.nextElementSibling].map(el=>el.outerHTML)};
    });
    await actual.evaluate((p,{still,theme})=>{
      document.documentElement.dataset.theme=theme;
      Object.assign(p.style,{backgroundImage:still.background,color:still.color,
        width:still.width+"px",height:still.height+"px",fontFamily:still.font});
      p.querySelector("video").style.background="transparent";
      if(!p.querySelector(".bar")){
        const controls=document.createElement("div");
        controls.style.cssText="position:absolute;left:14px;right:14px;bottom:14px;display:grid;gap:10px";
        controls.innerHTML=still.controls.join("");
        p.append(controls);
      }
    },{still,theme});
    const css=await spec.evaluate(()=>[...document.styleSheets[0].cssRules]
      .filter(rule=>rule.selectorText?.startsWith(".bar")).map(rule=>rule.cssText).join("\n"));
    await page.addStyleTag({content:css});
    assert.equal(await panel.locator(".banner").innerText(),await actual.getByRole("status").innerText());
    const actualImage=await actual.screenshot();
    const approved=await panel.screenshot();
    // Lay out the two captures without resampling either panel.
    const comparison=await (await browser).newPage();
    try{
      await comparison.setViewportSize({width:Math.ceil(box.width)*2+60,height:Math.ceil(box.height)+78});
      await comparison.setContent('<style>body{display:flex;gap:20px;margin:20px;background:'+
        (theme==="dark"?"#0e0f13;color:#eef0f5":"#fafafa;color:#14161a")+
        ';font:600 14px system-ui}img{display:block;margin-top:12px;border-radius:10px}</style>'+
        [approved,actualImage].map((bytes,index)=>'<div>'+(index?"Web":"Approved")+
          '<img src="data:image/png;base64,'+bytes.toString("base64")+'"></div>').join(""));
      await comparison.screenshot({path:path.join(directory,"06-recovery-"+theme+".png")});
    }finally{await comparison.close();}
  }finally{await spec.close();}
}

async function player(t){
  const page=await (await browser).newPage({viewport:{width:510,height:300}});
  t.after(()=>page.close());
  await page.route("https://viewer.test/",route=>route.fulfill({contentType:"text/html",
    body:'<div class="player" id="player"><video id="video"></video></div>'}));
  await page.goto("https://viewer.test/");
  const errors=[];
  page.on("pageerror",error=>errors.push(error.message));
  t.after(()=>assert.deepEqual(errors,[]));
  for(const file of ["hls.min.js","playback-policy.js","playback-control.js","player/player.js",
    "player/session.js","player/directed-change.js","player/stall-diagnosis.js","player/prepared-replacement.js","player/prepared-switch-measurement.js"]){
    await page.addScriptTag({path:path.join(web,file)});
  }
  await page.addScriptTag({content:`
    var PlaybackPolicy=PlurxPlaybackPolicy, TOKEN=null;
    var SERVER={playback_auto_abr:true}; PLAYER={
      fileContext:{source_ref:{kind:"shared",import_id:"test"}},meta:{sharedSourceName:"Maya"},
      sessionId:"active",mediaAttachment:{},wantsPlayback:true,started:true,
      ladder:[{height:480,total_kbps:1200},{height:720,total_kbps:2500}],
      method:"remux",abr:{stallEvents:{supply:[],decode:[]},switching:false},
      healthObservedAt:performance.now()
    };
    function attachmentEpisode(){
      const episode={player:PLAYER,loaders:new Set(),state:"presenting",attachment:{current:()=>true}};
      PLAYER.hlsStartup=episode;
      PLAYER.hls=episode.hls={};
      return episode;
    }
    var video=document.getElementById("video");
    Object.defineProperties(video,{videoHeight:{value:1080},paused:{value:false},readyState:{value:4}});
    function hasPendingPlaybackOpen(){return false}
    function playbackContext(){return {}}
    function clientLog(){}
    function qualityForce(){return "auto"}
    function playQuality(){return "auto"}
    function bufferRunway(){return 23}
    function stopPlayerForExhaustion(){window.result="exhausted"}
    function raisePlaybackSurface(kind,value){window.surface={kind,value}}
    function streamHasVideo(){return true}
    function playbackOwnsAttachedMedia(p){return p===PLAYER}
    function requestPlaybackVideoFrame(){return 1}
    function cancelPlaybackVideoFrame(){}
  `});
  await page.addStyleTag({path:path.join(web,"app.css")});
  await page.evaluate(()=>document.getElementById("player").classList.add("idle"));
  return page;
}

test("shared Auto stages a height while a copy still has buffer",async t=>{
  const page=await player(t);
  const result=await page.evaluate(async()=>{
    const asks=[];
    window.discoverQualityControl=async()=>{};
    window.qualityControlSupported=()=>false;
    PLAYER.controlReporter={};
    PLAYER.curSub=-1;
    // A control peer accepts the height, grants a dated offer and starts
    // staging. Exercise the shipped ask and its fallback/claim ownership.
    window.awaitPreparedOffer=async p=>{
      asks.push([playbackControlSelection(p).quality,p.directedChange.autoMove.retainIncumbent]);
      p.prepared={deadline:{atElapsed:48000}};
      return "prepared";
    };
    // A 3 Mbps body carrying 10 Mbps of film, after a 4 s production
    // wait. The loader's first progress mark excludes the producer wait.
    const episode=attachmentEpisode();
    const Loader=createHlsStartupLoader(class {
      load(context,config){ this.openAndSendXhr(config.xhr,context,config); }
      openAndSendXhr(){}
    },episode);
    const xhr=new EventTarget();
    xhr.status=200;
    xhr.setRequestHeader=()=>{};
    xhr.getResponseHeader=key=>key==="Content-Length"?"5000000":"0";
    const loader=new Loader({});
    loader.load({url:location.href+"f.ts",frag:{type:"main",duration:4}},{xhr},{});
    let now=performance.now()+4000;
    Object.defineProperty(performance,"now",{value:()=>now});
    window.queueAutoControllerTick=()=>{};
    xhr.dispatchEvent(new ProgressEvent("progress",{loaded:32768}));
    now+=2000;
    xhr.dispatchEvent(new ProgressEvent("progress",{loaded:782768}));
    const pressure=PLAYER.abr.qualityPressureTransfer;
    if(pressure?.bps!==3000000||pressure.mediaBps!==10000000)
      throw new Error("transfer should exclude producer wait");
    for(const patch of [{attachment:{}},{bps:12000000},{atMs:-60000}]){
      PLAYER.abr.qualityPressureTransfer={...pressure,...patch};
      if(sharedAutoRung(PLAYER,video,performance.now())) throw new Error("unowned or sufficient estimate");
    }
    PLAYER.abr.qualityPressureTransfer=pressure;
    PLAYER.healthObservedAt=now;
    await autoControllerTick();
    if(!PLAYER.abr.switching||PLAYER.directedChange?.commitTimer!=null)
      throw new Error("a second timer owns the dated offer");
    return asks;
  });
  assert.deepEqual(result,[[{mode:"auto",height:720},true]]);
});

test("first visible frame spends the remaining prepared offer",async t=>{
  const page=await player(t);
  const budget=await page.evaluate(()=>{
    const delays=[];
    window.setTimeout=(run,ms)=>delays.push(ms);
    preparedFirstFrame(PLAYER,{deadline:{atElapsed:48000,clock:{sample:()=>9000}}},
      video,()=>{},()=>{});
    return delays[0];
  });
  assert.equal(budget,39000);
});

test("shared control and media have nested request budgets",async t=>{
  const page=await player(t);
  const result=await page.evaluate(async()=>{
    let headers;
    window.fetch=async (url,init)=>{headers=new Headers(init.headers);return Response.json({});};
    await sendPlaybackControl("/control",{},null,null,38000);
    const config=sharedHlsLoadPolicies().fragLoadPolicy.default;
    return [headers.get("x-plurx-budget-ms"),config.maxTimeToFirstByteMs,config.maxLoadTimeMs];
  });
  assert.deepEqual(result,["38000",40000,120000]);
});

async function segment(page,delay=20000,terminal=false){
  const requests=[];
  await page.route("https://viewer.test/f.ts",async route=>{
    requests.push(route.request().headers()["x-plurx-budget-ms"]);
    if(terminal) return route.fulfill({status:410,json:{code:"session_ended"}});
    if(requests.length===1) return route.fulfill({status:503,headers:{"Retry-After":"1"},
      json:{code:"sharing_source_reconnecting",retry_after_ms:delay}});
    await route.fulfill({status:200,body:Buffer.from("fragment")});
  });
  await page.evaluate(()=>{
    const episode=attachmentEpisode();
    const Loader=createHlsStartupLoader(Hls.DefaultConfig.loader,episode);
    const loader=new Loader({xhrSetup:x=>x.setRequestHeader("authorization","Bearer fixture")});
    window.result=null;
    loader.load({url:"https://viewer.test/f.ts",responseType:"arraybuffer",frag:{type:"main",duration:4}},
      {loadPolicy:sharedHlsLoadPolicies().fragLoadPolicy.default,timeout:40000},
      {onError:e=>window.result="error "+e.code,onTimeout:()=>window.result="timeout",
        onSuccess:r=>window.result=new TextDecoder().decode(r.data)});
  });
  return requests;
}

test("typed 20 second outage plays through without replacing the attachment",async t=>{
  const page=await player(t);
  await page.clock.install();
  await page.clock.pauseAt(new Date(Date.now()+2000));
  const requests=await segment(page);
  const banner=page.getByRole("status");
  await banner.waitFor({timeout:12000});
  const sentence="Reconnecting to Maya's Cinema. Playing from your buffer.";
  assert.equal(await banner.innerText(),sentence);
  await page.evaluate(()=>{ window.originalAttachment=PLAYER.mediaAttachment; });
  if(process.env.SPR_SCREENSHOTS){
    for(const theme of ["dark","light"]){
      await recoveryProof(page,theme);
    }
  }
  await page.clock.fastForward(19999);
  assert.deepEqual(requests,["38000"]);
  assert.equal(await page.evaluate(()=>result),null);
  await page.clock.fastForward(1);
  await page.clock.resume();
  await page.waitForFunction(()=>result!==null,null,{timeout:12000});
  assert.equal(await page.evaluate(()=>result),"fragment");
  assert.equal(await banner.count(),0);
  assert.equal(await page.evaluate(()=>originalAttachment===PLAYER.mediaAttachment),true);
  assert.deepEqual(requests,["38000","38000"]);
});

test("a retired share stops the attachment without consuming a retry",async t=>{
  const page=await player(t);
  const requests=await segment(page,0,true);
  await page.waitForFunction(()=>result!==null,null,{timeout:12000});
  assert.equal(await page.evaluate(()=>PLAYER.sessionTerminal?.reason),"session_ended");
  assert.equal(await page.evaluate(()=>surface.value.title),"Shared playback ended");
  assert.equal(await page.getByRole("status").count(),0);
  assert.deepEqual(requests,["38000"]);
});

test("recovery budget cannot schedule beyond expiry",async t=>{
  const page=await player(t);
  const requests=await segment(page,61000);
  await page.waitForFunction(()=>result!==null,null,{timeout:12000});
  assert.equal(await page.evaluate(()=>result),"exhausted");
  assert.equal(await page.evaluate(()=>surface.value.title),"Maya's Cinema stopped responding.");
  assert.equal(await page.getByRole("status").count(),0);
  assert.deepEqual(requests,["38000"]);
});

test("control replays one sequence after B's delay and stops on retirement",async t=>{
  const page=await player(t);
  const result=await page.evaluate(async()=>{
    const control=PlurxPlaybackControl;
    const timers=new Map(),requests=[],delays=[];
    let perf=0,n=0;
    const clock=new control.ElapsedClock({perfNow:()=>perf,wallNow:()=>perf});
    const snapshot={demand:"active",position_ms:1000,buffered_from_ms:1000,buffered_through_ms:11000,
      playback_rate:1,render_state:"rendering",seek_target_ms:null,observed_download_bps:null,
      selection:{quality:{mode:"auto"},audio_track:0,subtitle:{mode:"off",track:null},audio_offset_ms:0,
        codec:"auto",dynamic_range:"auto"},
      capabilities:{platform:"web",max_height:1080,codecs:["h264"],dynamic_ranges:["sdr"],dual_player_preparation:true},
      observation:null,acknowledgement:null};
    const owner=Object.freeze({lifecycleId:"test",attachmentGeneration:1});
    const exchanges=[];
    const reporter=new control.Reporter({
      onExchange:({error})=>exchanges.push(error?.code||error?.name||"accepted"),
      sharedSuccessor:true,bootstrap:{protocol:control.PROTOCOL,url:"/api/v1/hls/s/control",
        generation:"11111111-1111-4111-8111-111111111111",control_epoch:1,next_exchange_ms:5000,lease_timeout_ms:300000},
      clientInstanceId:"22222222-2222-4222-8222-222222222222",clock,now:()=>perf,
      capture:()=>control.capture(snapshot,0,owner),
      send:async(url,request,signal,budget)=>{
        requests.push([request.sequence,budget]);
        if(requests.length===1)throw Object.assign(new Error(),{status:503,
          code:"sharing_source_reconnecting",retryAfterMs:20000});
        if(requests.length===3)throw Object.assign(new Error(),{status:410,code:"session_ended"});
        return {protocol:control.PROTOCOL,generation:request.generation,
          control_epoch:request.control_epoch,accepted_sequence:request.sequence,action:{type:"none"}};
      },
      setTimer(fn,ms){delays.push(ms);timers.set(++n,{fn,ms});return n;},
      clearTimer:id=>timers.delete(id)
    });
    reporter.start();
    // A fresh snapshot queued while replaying is due after acknowledgement.
    for(let round=0;round<3;round++){
      await Promise.resolve();
      await Promise.resolve();
      const next=[...timers.entries()][0];
      if(!next) break;
      const [id,{ms,fn}]=next;
      timers.delete(id);perf+=ms;fn();
    }
    await Promise.resolve();
    return {requests,exchanges,delays,stopped:reporter.stopped};
  });
  assert.deepEqual(result.exchanges,["sharing_source_reconnecting","accepted","session_ended"]);
  assert.deepEqual(result.requests,[[1,38000],[1,38000],[2,38000]]);
  assert.deepEqual(result.delays,[40000,20000,40000,250,40000]);
  assert.equal(result.stopped,true);
});
