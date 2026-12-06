"use strict";
// Shipped assets in a real browser, intercepted server authority. A Library
// channel play begun on the channels page owns a stage on that page: Smaller
// returns the picture there instead of closing it, the stage survives the
// page's own repaints and re-tunes, and only a slotless play hides the size
// control. Layout and ownership only: no frame has to decode, so the bundled
// headless shell (no H.264) is enough. WATCH_MEDIA is any local MP4.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright");
const {test}=require("node:test");
const assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path");
const root=path.resolve(__dirname,"../../crates/plurxd/src/web");
const media=process.env.WATCH_MEDIA?fs.readFileSync(process.env.WATCH_MEDIA):Buffer.alloc(0);
const now=Date.now();
const channel={id:"lc-1",name:"Coastline",enabled:true,favourite:false,can_edit:false,revision:1,
  now:{channel_id:"lc-1",title:"Beyond the horizon",item_id:20,file_id:120,starts_at_ms:now-60000,ends_at_ms:now+3540000},next:null};
test("a Library channel play keeps a page stage that Smaller returns to",async()=>{
  const browser=await chromium.launch({headless:true});
  const page=await browser.newPage({viewport:{width:1440,height:1000}});
  const errors=[];page.on("pageerror",e=>errors.push(e.message));
  await page.addInitScript(()=>{localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_layout","classic");localStorage.setItem("plurx_watch_player_size","compact");});
  await page.route("http://watch.test/**",async route=>{
    const u=new URL(route.request().url()),p=u.pathname,k=p.replace("/api/v1","");
    if(p==="/")return route.fulfill({contentType:"text/html",body:fs.readFileSync(path.join(root,"index.html"))});
    if(p.startsWith("/assets/")){const f=path.join(root,p.slice(8));return fs.existsSync(f)?route.fulfill({contentType:p.endsWith(".css")?"text/css":"text/javascript",body:fs.readFileSync(f)}):route.fulfill({status:404,body:""});}
    if(p==="/fixture.mp4")return route.fulfill({contentType:"video/mp4",headers:{"accept-ranges":"bytes"},body:media});
    let answer={};
    if(k==="/server")answer={name:"Cinema",version:"dev",setup_required:false,features:{library_channels:true}};
    else if(k==="/me")answer={id:"1",username:"Viewer",is_admin:false};
    else if(k==="/libraries")answer=[];
    else if(k==="/library-channels")answer=[channel];
    else if(k==="/library-channels/guide")answer=[channel.now];
    else if(k.includes("/decision"))answer={method:"direct_play",play_url:"/fixture.mp4",source:{video_codec:"h264",width:640,height:360,duration_ms:3600000},audio:[],subtitles:[],ladder:[],reasons:[],delivered_dynamic_range:"sdr"};
    else if(k==="/activity")answer={streams:0,scanning:0};
    else if(k==="/dvr/overview")answer={counts:{},active:[],availability:"complete"};
    else if(k==="/dvr/reminders")answer={rows:[]};
    return route.fulfill({contentType:"application/json",body:JSON.stringify(answer)});
  });
  const state=()=>page.evaluate(()=>{
    const stage=document.getElementById("lc-stage"),slot=document.getElementById("watch-slot");
    const larger=document.getElementById("pblarger");
    return {stage:!!stage,stageFirst:!!stage&&document.getElementById("main").firstChild===stage,
      slotInStage:!!slot&&!!stage&&stage.contains(slot),mode:WATCH?.mode||null,size:WATCH?.size||null,
      open:document.getElementById("modal").classList.contains("open"),
      full:document.getElementById("modal").classList.contains("watch-full"),
      wide:!!stage?.classList.contains("watch-wide"),larger:larger&&larger.isConnected?larger.textContent:null,
      now:document.getElementById("lc-stage-now")?.textContent||""};
  });
  try{
    await page.goto("http://watch.test/#/library-channels");
    await page.waitForFunction(()=>document.querySelector(".lc-card"));
    await page.evaluate(()=>{libraryChannelWatchProgramme("lc-1",120,20);});
    await page.waitForFunction(()=>WATCH?.channel&&document.getElementById("modal").classList.contains("open"));
    let s=await state();
    assert.equal(s.mode,"slot","a play begun on the channels page lands in the page stage");
    assert.ok(s.stage&&s.stageFirst&&s.slotInStage,"the stage leads the page and holds the slot");
    assert.equal(s.full,false,"the picture is not page-filling");
    assert.match(s.now,/Beyond the horizon/,"the stage says what is playing");
    assert.equal(s.larger,"Larger","the size control is offered");

    await page.click("#pblarger");
    s=await state();
    assert.deepEqual([s.size,s.wide,s.larger,s.open],["wide",true,"Smaller",true],"Larger widens the stage");
    await page.click("#pblarger");
    s=await state();
    assert.deepEqual([s.size,s.wide,s.open],["compact",false,true],"Smaller narrows it and keeps playing");

    // The reported bug: page-filling, Smaller closed the player.
    await page.evaluate(()=>{WATCH.mode="full";watchLayout();});
    s=await state();
    assert.equal(s.larger,"Smaller","page-filling offers Smaller");
    await page.click("#pblarger");
    s=await state();
    assert.deepEqual([s.mode,s.full,s.open],["slot",false,true],"Smaller returns to the stage instead of closing");

    const slotBefore=await page.evaluateHandle(()=>document.getElementById("watch-slot"));
    await page.evaluate(()=>libraryChannelsPaint());
    s=await state();
    assert.ok(s.stageFirst&&s.slotInStage,"a page repaint keeps the stage at the top");
    assert.equal(await page.evaluate(before=>before===document.getElementById("watch-slot")&&watchSlotMounted(),slotBefore),true,
      "the slot is the same node after a repaint, so the picture stays attached to it");

    // A re-tune (another programme) keeps the stage instead of collapsing the page.
    await page.evaluate(()=>{closePlayer({keepChannelStage:true});return libraryChannelWatchProgramme("lc-1",120,20,"Second programme");});
    await page.waitForFunction(()=>WATCH?.channel&&document.getElementById("modal").classList.contains("open"));
    s=await state();
    assert.equal(s.mode,"slot","the replacement play takes the same stage");
    assert.match(s.now,/Second programme/,"and the stage follows it");

    await page.evaluate(()=>closePlayer());
    await page.waitForFunction(()=>!document.getElementById("modal").classList.contains("open"));
    s=await state();
    assert.equal(s.stage,false,"closing gives the page its space back");

    // Slotless: no page to return to, so no Smaller that would only close.
    await page.evaluate(()=>play(120,"Elsewhere",0,0,{title:"Elsewhere"}));
    await page.waitForFunction(()=>WATCH&&document.getElementById("modal").classList.contains("open"));
    s=await state();
    assert.deepEqual([s.mode,s.larger],["full",null],"a slotless play does not offer Smaller");
    await page.evaluate(()=>closePlayer());
    assert.deepEqual(errors,[],"no page errors");
  }finally{await browser.close();}
});
