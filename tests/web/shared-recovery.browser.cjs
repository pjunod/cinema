"use strict";
// Exercise the shipped control, Auto and media owners in a browser.
// The live HLS case runs both decoders against a synthetic Receiver.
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

async function player(t,origin="https://viewer.test/"){
  const page=await (await browser).newPage({viewport:{width:510,height:300}});
  t.after(()=>page.close());
  await page.route(origin,route=>route.fulfill({contentType:"text/html",
    body:'<div class="player" id="player"><video id="video" muted playsinline></video></div>'}));
  await page.goto(origin);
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
    if(location.hostname==="viewer.test") Object.defineProperties(video,{videoHeight:{value:1080},paused:{value:false},readyState:{value:4}});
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
    const state=PLAYER.prepared;
    state.sharedContext={...PLAYER.fileContext};
    state.selection={height:480};
    if(preparedQualityProofReady(PLAYER,state)) throw new Error("wrong shared height accepted");
    state.selection.height=720;
    if(!preparedQualityProofReady(PLAYER,state)) throw new Error("requested shared height blocked");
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

test("typed retry honors the exact delay and clears the banner",async t=>{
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

// Generate finite, silent VODs locally. Body shaping happens below HTTP, so
// both HLS pipelines use real XHR progress, MSE appends and decoded frames.
async function films(t){
  const fs=require("node:fs"),http=require("node:http");
  const target=path.resolve(__dirname,"../../target");
  fs.mkdirSync(target,{recursive:true});
  const dir=fs.mkdtempSync(path.join(target,"shared-hls-"));
  t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
  const files=new Map();
  for(const [name,size,seconds] of [["active","960x540",46],["spare","426x240",14]]){
    require("node:child_process").execFileSync("ffmpeg",["-nostdin","-v","error","-f","lavfi","-i",
      "testsrc2=s="+size+":r=8:d="+seconds,"-an","-c:v","libx264","-threads","2","-preset","ultrafast",
      "-pix_fmt","yuv420p","-g","16","-sc_threshold","0","-f","hls","-hls_time","2",
      "-hls_playlist_type","vod",path.join(dir,name+".m3u8")]);
  }
  for(const file of fs.readdirSync(dir)) files.set("/"+file,fs.readFileSync(path.join(dir,file)));
  const requests=[];
  const server=http.createServer(async(req,res)=>{
    const filename=req.url.replace(/^\/api\/v1\/hls\/spare\//,"/").replace("/index.m3u8","/spare.m3u8");
    const body=files.get(filename);
    if(!body){res.writeHead(404);res.end();return;}
    const manifest=req.url.endsWith(".m3u8");
    const headers={"Content-Type":manifest?"application/vnd.apple.mpegurl":"video/mp2t",
      "Content-Length":body.length,"Cache-Control":"no-store","X-Plurx-Producer-Paced":"0"};
    if(req.url==="/active18.ts"){
      requests.push(Date.now());
      if(requests.length===1){
        res.writeHead(503,{"Content-Type":"application/json","Retry-After":"20"});
        res.end(JSON.stringify({code:"sharing_source_reconnecting",retry_after_ms:20000}));
        return;
      }
    }
    res.writeHead(200,headers);
    if(req.url==="/active19.ts"){
      // Deliver this two-second fragment over six seconds.
      for(let part=0;part<30&&!res.destroyed;part++){
        res.write(body.subarray(Math.floor(part*body.length/30),Math.floor((part+1)*body.length/30)));
        await new Promise(resolve=>setTimeout(resolve,200));
      }
    }else res.write(body);
    res.end();
  });
  await new Promise((resolve,reject)=>server.once("error",reject).listen(0,"127.0.0.1",resolve));
  t.after(()=>{server.close();server.closeAllConnections();});
  return {origin:"http://127.0.0.1:"+server.address().port+"/",requests};
}

test("live HLS survives 20 seconds offline and stages a lower stream on a slow link",
  {timeout:60000},async t=>{
  const {origin,requests}=await films(t);
  const page=await player(t,origin);
  for(const file of ["measurements.js","decode-margin.js","video-frames.js"])
    await page.addScriptTag({path:path.join(web,"player",file)});
  await page.evaluate(()=>{
    const p=PLAYER,episode=attachmentEpisode();
    window.incumbent=p.mediaAttachment;
    p.ladder=[{height:240,total_kbps:240}];
    p.curSub=-1;
    window.discoverQualityControl=async()=>{};
    window.qualityControlSupported=()=>false;
    window.pollSessionHealth=async()=>{p.healthObservedAt=performance.now();};
    window.waits=[];
    window.clientLog=row=>{if(row.level==="warn")fatalErrors.push(row.message);};
    window.fatalErrors=[];
    // The synthetic receiver returns an offer for the requested height.
    // Let the normal waiter confirm that the preparation was actually built.
    window.SHARED_DECISION={successor:(context,offer)=>({...context,session_id:offer.session_id})};
    p.controlReporter={bootstrap:{generation:"test",control_epoch:1},notify(){
      if(p.controlAcknowledgements?.some(row=>row.state==="buffer_ready")){
        window.staged={successor:preparedVideoElement().videoHeight,runway:bufferRunway(video),
          attached:p.mediaAttachment===incumbent&&!video.paused};
      }
      if(!p.directedChange||p.prepared||window.ask) return true;
      window.ask={quality:playbackControlSelection(p).quality,runway:bufferRunway(video),
        rate:p.abr.qualityPressureTransfer};
      setTimeout(()=>{
        const waiter=p.controlWaiters.find(row=>row.kind==="offer");
        const action={type:PlurxPlaybackControl.PREPARE_ACTION_TAG,action_id:crypto.randomUUID(),
          session_id:"spare",playlist_url:"/api/v1/hls/spare/index.m3u8",
          media_origin_ms:Math.floor(video.currentTime*1000),expires_in_ms:45000,
          effective_selection:{height:ask.quality.height,codec:"server_selected",quality_auto:true,audio_offset_ms:0}};
        settlePreparedOfferWaiter(p,waiter,true,{action},null);
        const clock=new PlurxPlaybackControl.ElapsedClock();
        handlePreparedReplacementAction(p,action,{clock,sent:{elapsed:clock.sample(),epoch:clock.epoch}});
      },0);
      return true;
    }};
    const hls=new Hls({loader:createHlsStartupLoader(Hls.DefaultConfig.loader,episode),
      ...sharedHlsLoadPolicies(),enableWorker:false,maxBufferLength:40,maxMaxBufferLength:42});
    p.hls=episode.hls=hls;
    hls.on(Hls.Events.ERROR,(_,error)=>{fatalErrors.push([error.details,error.error?.message]);});
    hls.loadSource(location.href+"active.m3u8");
    hls.attachMedia(video);
    video.muted=true;
    video.play().catch(e=>fatalErrors.push(e.message));
  });
  await page.getByRole("status").waitFor({timeout:12000}).catch(async err=>{
    console.log(await page.evaluate(()=>[video.currentTime,video.error?.message,PLAYER.hls?.url,fatalErrors]));
    throw err;
  });
  await page.waitForFunction(()=>video.currentTime>0.25&&bufferRunway(video)>25);
  const start=await page.evaluate(()=>{
    video.addEventListener("waiting",()=>waits.push(video.currentTime));
    return {position:video.currentTime,runway:bufferRunway(video)};
  });
  assert.ok(start.runway>25);
  await page.getByRole("status").waitFor({state:"detached",timeout:30000});
  assert.equal(requests.length,2);
  assert.ok(requests[1]-requests[0]>=19900);
  assert.ok(await page.evaluate(()=>video.currentTime)-start.position>18);
  await page.waitForFunction(()=>window.staged,null,{timeout:9500}).catch(async err=>{
    console.log(await page.evaluate(()=>[window.ask,PLAYER.directedChange?.outcome,PLAYER.prepared?.state,fatalErrors]));
    throw err;
  });
  const result=await page.evaluate(()=>{
    const evidence={quality:ask.quality,pressure:ask.rate.bps<ask.rate.mediaBps,runway:ask.runway,
      playing:staged.attached&&staged.runway>0,successor:staged.successor,waits,fatalErrors};
    PLAYER.hls.destroy();
    PLAYER.prepared?.hls?.destroy();
    return evidence;
  });
  assert.deepEqual(result.quality,{mode:"auto",height:240});
  assert.ok(result.pressure&&result.runway>0&&result.playing);
  assert.equal(result.successor,240);
  assert.deepEqual(result.waits,[]);
  assert.deepEqual(result.fatalErrors,[]);
});

test("uncommitted spare replies cannot end, start or clear incumbent recovery",async t=>{
  const page=await player(t);
  const result=await page.evaluate(()=>{
    const p=PLAYER;
    const state={hls:{},sessionId:"spare",sharedContext:{...p.fileContext}};
    // Include the reversible session swap, before the Receiver accepts it.
    p.sessionId=state.sessionId;
    p.hls=state.hls;
    const delivered=[];
    const Loader=createPreparedHlsLoader(class {
      readystatechange(){delivered.push(this.loader.status);}
    },p,state);
    const loader=new Loader();
    loader.stats={aborted:false};
    loader.callbacks={};
    loader.context={frag:{}};
    function reply(status,code){
      loader.loader={status,readyState:4,responseText:JSON.stringify({code}),getResponseHeader:()=>null};
      loader.readystatechange();
    }
    reply(503,"sharing_source_reconnecting");
    if(p.sharedRecovery) throw new Error("the spare raised the incumbent banner");
    showSharedRecovery(p,"media",true);
    const original=p.sharedRecovery;
    state.hlsAdopted=true;
    reply(200);
    reply(410,"session_ended");
    if(p.sharedRecovery!==original||p.sessionTerminal||window.result) throw new Error("incumbent lost");
    p.fileContext=state.sharedContext;
    reply(200);
    return {delivered,cleared:!p.sharedRecovery};
  });
  assert.deepEqual(result,{delivered:[503,200,410,200],cleared:true});
});

test("only a typed outage extends the shared startup deadline",async t=>{
  const page=await player(t);
  await page.clock.install();
  await page.clock.pauseAt(new Date(Date.now()+1000));
  const budgets=await page.evaluate(()=>{
    const episode=attachmentEpisode();
    episode.mediaAttachment=PLAYER.mediaAttachment;
    episode.state="active";
    episode.deadlineMs=performance.now()+PlaybackPolicy.HLS_STARTUP.cold_deadline_ms;
    const delays=[];
    window.setTimeout=(fn,ms)=>delays.push(ms);
    armStall(0,12000);
    const initial=episode.deadlineMs-performance.now();
    showSharedRecovery(PLAYER,"media",true);
    return [delays[0],initial,episode.deadlineMs-performance.now()];
  });
  assert.deepEqual(budgets,[12000,12000,60000]);
});
