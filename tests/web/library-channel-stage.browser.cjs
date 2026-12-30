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
const lc=(id,name,title,fileId)=>({id,name,enabled:true,favourite:false,can_edit:false,revision:1,
  now:{channel_id:id,title,item_id:fileId-100,file_id:fileId,starts_at_ms:now-60000,ends_at_ms:now+3540000},next:null});
const channels=[lc("lc-1","Coastline","Beyond the horizon",120),{...lc("lc-2","Harbour","Open water",121),can_edit:true}];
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
    else if(k==="/library-channels")answer=channels;
    else if(k==="/library-channels/guide")answer=channels.map(row=>row.now);
    else if(/^\/library-channels\/[^/]+\/resolve$/.test(k)){
      const row=channels.find(c=>c.id===k.split("/")[2]);
      answer={source:"library",channel_id:row.id,definition_revision:1,generation_id:"g1",occurrence:{cycle:1,ordinal:1},
        server_now_ms:Date.now(),starts_at_ms:row.now.starts_at_ms,ends_at_ms:row.now.ends_at_ms,item_id:row.now.item_id,
        file_id:row.now.file_id,position_ms:60000,capabilities:{join_schedule:true,watch_from_start:true,seek_while_following:false,record:false}};
    }
    else if(k.includes("/files/999/"))return route.fulfill({status:500,contentType:"application/json",body:JSON.stringify({error:"Fixture refused"})});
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
    await page.waitForFunction(()=>document.querySelector(".lc-row"));
    // A row's More menu closes on Esc through the shared keyboard adapter.
    await page.click(".lc-more>summary");
    await page.keyboard.press("Escape");
    assert.equal(await page.evaluate(()=>!document.querySelector(".lc-more[open]")&&document.activeElement?.tagName==="SUMMARY"),true,
      "Esc closes the More menu and returns focus to it");

    await page.evaluate(()=>{libraryChannelWatchProgramme("lc-1",120,20);});
    await page.waitForFunction(()=>WATCH?.channel&&document.getElementById("modal").classList.contains("open"));
    let s=await state();
    assert.equal(s.mode,"slot","a play begun on the channels page lands in the page stage");
    assert.ok(s.stage&&s.stageFirst&&s.slotInStage,"the stage leads the page and holds the slot");
    assert.equal(s.full,false,"the picture is not page-filling");
    assert.match(s.now,/Beyond the horizon/,"the stage says what is playing");
    assert.equal(s.larger,"Larger","the size control is offered");

    // Only the picture wakes its controls; the rest of the page is the page's.
    const idle=()=>page.evaluate(()=>document.getElementById("player").classList.contains("idle"));
    const over=async selector=>{const b=await page.locator(selector).boundingBox();await page.mouse.move(b.x+b.width/2,b.y+b.height/2,{steps:3});};
    await over("#lc-stage-now");
    await page.evaluate(()=>document.getElementById("player").classList.add("idle"));
    await page.mouse.move(1430,990,{steps:3});
    await over("#lc-stage-now");
    await page.mouse.down();await page.mouse.up();
    assert.equal(await idle(),true,"the pointer beside the picture leaves the controls hidden");
    await over("#player");
    assert.equal(await idle(),false,"the pointer over the picture shows them");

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

    // With the channel playing beside the rows, Esc still closes the menu
    // and leaves the play alone.
    await page.click(".lc-more>summary");
    await page.keyboard.press("Escape");
    assert.deepEqual(await page.evaluate(()=>[!!document.querySelector(".lc-more[open]"),!!WATCH,document.getElementById("modal").classList.contains("open")]),
      [false,true,true],"Esc in the menu closes only the menu while a channel plays");

    await page.evaluate(()=>closePlayer());
    await page.waitForFunction(()=>!document.getElementById("modal").classList.contains("open"));
    s=await state();
    assert.equal(s.stage,false,"closing gives the page its space back");

    // Let a first tune finish attaching after a second tune has begun but
    // while the second resolve is pending. Its cleanup must preserve the
    // new tune and the page stage that the replacement will inherit.
    const retuneWhileResolving=rejectReplacement=>page.evaluate(async rejectReplacement=>{
      const originalPlay=play,originalApi=api;
      let finishIncumbent,releaseReplacement,incumbentAttached;
      const incumbentReady=new Promise(resolve=>{incumbentAttached=resolve;});
      const incumbentHold=new Promise(resolve=>{finishIncumbent=resolve;});
      const replacementHold=new Promise(resolve=>{releaseReplacement=resolve;});
      play=async(...args)=>{
        const result=await originalPlay(...args);
        if(args[0]===120&&args[4]?.libraryChannelHost?.following){
          incumbentAttached();
          await incumbentHold;
        }
        return result;
      };
      api=async(...args)=>{
        if(args[0]==="/library-channels/lc-2/resolve"){
          await replacementHold;
          if(rejectReplacement)throw new Error("Fixture replacement refused");
        }
        return originalApi(...args);
      };
      try{
        const incumbent=libraryChannelTune("lc-1");
        await Promise.race([incumbentReady,incumbent.then(()=>{
          throw new Error("the first tune settled before attaching to the page stage");
        })]);
        const stage=document.getElementById("lc-stage");
        const initialMode=WATCH?.mode;
        const initialFull=document.getElementById("modal").classList.contains("watch-full");
        const replacement=libraryChannelTune("lc-2");
        finishIncumbent();
        await incumbent;
        releaseReplacement();
        await replacement;
        const owner=PLAYER?.libraryChannel;
        return {initialMode,initialFull,name:WATCH?.channel?.name??null,
          sameStage:!!stage&&stage===document.getElementById("lc-stage"),mode:WATCH?.mode??null,
          followsSchedule:!!owner&&LIBRARY_CHANNEL_TUNE.current({sequence:owner.tune_sequence})};
      }finally{
        play=originalPlay;
        api=originalApi;
      }
    },rejectReplacement);
    assert.deepEqual(await retuneWhileResolving(true),
      {initialMode:"slot",initialFull:false,name:"Coastline",sameStage:true,mode:"slot",followsSchedule:true},
      "a refused replacement leaves the incumbent following its own schedule");
    await page.evaluate(()=>closePlayer());
    assert.deepEqual(await retuneWhileResolving(false),
      {initialMode:"slot",initialFull:false,name:"Harbour",sameStage:true,mode:"slot",followsSchedule:true},
      "a superseded tune leaves the pending replacement and its existing stage intact");

    // Watch from Start takes ownership while an earlier Tune in is resolving.
    const personalPlayback=await page.evaluate(async()=>{
      const originalApi=api;
      let resolveEntered,finishResolve;
      const pending=new Promise(resolve=>{resolveEntered=resolve;});
      const hold=new Promise(resolve=>{finishResolve=resolve;});
      api=async(...args)=>{
        if(args[0]==="/library-channels/lc-1/resolve"){
          resolveEntered();
          await hold;
        }
        return originalApi(...args);
      };
      try{
        const tune=libraryChannelTune("lc-1");
        await Promise.race([pending,tune.then(()=>{
          throw new Error("the pending tune settled before its resolve");
        })]);
        await libraryChannelWatchFromStart();
        finishResolve();
        await tune;
        return [WATCH?.channel?.name,WATCH?.channel?.following];
      }finally{
        finishResolve();
        api=originalApi;
      }
    });
    assert.deepEqual(personalPlayback,["Harbour",false],
      "the late tune cannot replace personal playback");

    // A reopen of the same file with an item page still remembered from an
    // earlier visit must not turn the channel play into an item play.
    await page.evaluate(()=>{libraryChannelWatchProgramme("lc-1",120,20);});
    await page.waitForFunction(()=>WATCH?.channel&&!WATCH.channel.following);
    await page.evaluate(()=>{WATCH_ITEM_PAGE={item:{id:"20",kind:"movie",title:"Beyond the horizon"},files:[{id:"120"}]};
      return play(PLAYER.fileId,PLAYER.title,0,0,PLAYER.meta);});
    assert.equal(await page.evaluate(()=>location.hash),"#/library-channels","the route stays on the channels page");
    assert.equal(await page.evaluate(()=>WATCH&&WATCH.page),null,"and the play stays the stage's, not the item's");
    await page.evaluate(()=>{WATCH_ITEM_PAGE=null;});

    // A play refused before it can attach leaves no empty stage behind.
    await page.evaluate(()=>libraryChannelWatchProgramme("lc-1",999,899).catch(()=>{}));
    await page.waitForTimeout(500);
    assert.equal(await page.evaluate(()=>{const stage=document.getElementById("lc-stage");return !stage||(!!WATCH&&WATCH.channelStage===stage);}),true,
      "a stage on the page is always the open player's");
    await page.evaluate(()=>closePlayer());
    await page.waitForFunction(()=>!document.getElementById("lc-stage"));

    // Narrow: the stage stacks and the picture keeps a phone-sized slot.
    await page.setViewportSize({width:500,height:900});
    await page.evaluate(()=>{libraryChannelWatchProgramme("lc-1",120,20);});
    await page.waitForFunction(()=>WATCH?.channel);
    const narrow=await page.evaluate(()=>({display:getComputedStyle(document.getElementById("lc-stage")).display,
      height:document.getElementById("watch-slot").getBoundingClientRect().height,mode:WATCH.mode}));
    assert.equal(narrow.mode,"slot","narrow still plays in the stage");
    assert.equal(narrow.display,"block","the stage stacks under 760 px");
    assert.ok(narrow.height>200,"and the slot keeps a usable picture height");
    await page.evaluate(()=>closePlayer());
    await page.setViewportSize({width:1440,height:1000});

    // Slotless: no page to return to, so no Smaller that would only close.
    await page.evaluate(()=>play(120,"Elsewhere",0,0,{title:"Elsewhere"}));
    await page.waitForFunction(()=>WATCH&&document.getElementById("modal").classList.contains("open"));
    s=await state();
    assert.deepEqual([s.mode,s.larger],["full",null],"a slotless play does not offer Smaller");
    await page.evaluate(()=>closePlayer());
    assert.deepEqual(errors,[],"no page errors");
  }finally{await browser.close();}
});

// The other watch stage is the item page. It owns chapter requests until
// the strip is replaced or watchDetach retires it. Use a loopback origin
// here because intercepting requests disables Chromium's HTTP cache.
const http=require("node:http");
const {once}=require("node:events");

async function chapterRail(t,reply){
  const server=http.createServer((request,response)=>{
    if(request.url.startsWith("/api/"))return reply(request,response);
    response.writeHead(200,{"Content-Type":"text/html"});
    response.end('<div id="modal"></div><div id="player"></div><section id="watch-rail"></section>');
  });
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  t.after(()=>{server.close();server.closeAllConnections();});
  const browser=await chromium.launch();
  t.after(()=>browser.close());
  const page=await browser.newPage();
  page.setDefaultTimeout(3500);
  await page.goto("http://127.0.0.1:"+server.address().port);
  await page.addStyleTag({content:".watch-chapters{display:flex;width:300px;overflow:auto}.watch-chapter{flex:0 0 120px;min-width:0}.watch-chapter-art img{width:100%}.watch-chapter-art{display:block;height:60px}"});
  for(const file of ["core/file-context.js","player/watch-presentation.js","detail/watch-browser.js"])
    await page.addScriptTag({path:path.join(root,file)});
  await page.evaluate(()=>{
    Object.assign(window,{TOKEN:"test",AUTH_GENERATION:1,PLAYER:{fileId:7},tok:String,esc:String,
      fmtDur:String,clockFromSec:String,watchMarkChapter:()=>{}});
    window.render=(count,accepted=true)=>{
      const file={id:7,size:123,duration_ms:60000,chapters:Array.from({length:count},(_,i)=>({start_ms:i*1000}))};
      WATCH??={folds:{rail:true}};
      WATCH.accepted=accepted?"1":null;
      WATCH.page={item:{kind:"movie"},files:[file]};
      watchRenderChapters();
    };
  });
  return page;
}

test("chapter rail revalidates same-size replacements and reuses unchanged JPEGs",async t=>{
  let version=1;
  const validators=[];
  const page=await chapterRail(t,(request,response)=>{
    const tag='"ch-7-123-'+version+'-0"';
    validators.push(request.headers["if-none-match"]);
    const hit=validators.at(-1)===tag;
    response.writeHead(hit?304:200,{"Content-Type":"image/jpeg","Cache-Control":"private, max-age=604800",ETag:tag});
    response.end(hit?undefined:images[version-1]);
  });
  const images=(await page.evaluate(()=>[10,20].map(width=>{
    const canvas=document.createElement("canvas");
    canvas.width=width;canvas.height=10;
    return canvas.toDataURL("image/jpeg").split(",")[1];
  }))).map(data=>Buffer.from(data,"base64"));
  for(version of [1,1,2]){
    await page.evaluate(()=>render(1));
    await page.waitForSelector(".watch-chapter-art img");
    assert.equal(await page.locator(".watch-chapter-art img").evaluate(img=>img.naturalWidth),version*10);
  }
  assert.deepEqual(validators,[undefined,'"ch-7-123-1-0"','"ch-7-123-1-0"']);
});

test("fold and detach cancel active chapter requests and reopening starts a new queue",async t=>{
  let opened=0,closed=0;
  const page=await chapterRail(t,(_,response)=>{
    opened++;
    response.on("close",()=>closed++);
  });
  const waitFor=require("node:timers/promises").setTimeout;
  const counts=async (started,ended)=>{
    for(let n=0;n<100&&(opened!==started||closed!==ended);n++)await waitFor(20);
    assert.deepEqual([opened,closed],[started,ended]);
  };
  await page.evaluate(()=>render(20,false));
  await waitFor(100);
  await counts(0,0);
  await page.evaluate(()=>render(20));
  await counts(2,0);
  await page.evaluate(()=>watchToggleFold("rail"));
  await counts(2,2);
  await page.evaluate(()=>watchToggleFold("rail"));
  await counts(4,2);
  await page.evaluate(()=>watchDetach());
  await counts(4,4);
});

test("only transient chapter failures retry once and cancellation clears backoff",async t=>{
  const attempts=[0,0,0];
  const page=await chapterRail(t,(request,response)=>{
    const i=Number(request.url.split("/")[6]);
    attempts[i]++;
    response.writeHead([503,404,202][i],{"Cache-Control":"no-store"});
    response.end();
  });
  await page.clock.install();
  await page.evaluate(()=>{
    const schedule=window.setTimeout;
    window.backoffs=0;
    window.setTimeout=(fn,delay,...args)=>{
      if(delay===4000)window.backoffs++;
      return schedule(fn,delay,...args);
    };
    render(3);
  });
  await page.waitForSelector(".watch-art-missing");
  await page.waitForFunction(()=>window.backoffs===2);
  assert.deepEqual(attempts,[1,1,1]);
  await page.clock.fastForward(4100);
  await page.waitForFunction(()=>document.querySelectorAll(".watch-art-missing").length===3);
  assert.deepEqual(attempts,[2,1,2]);
  await page.evaluate(()=>render(1));
  await page.waitForFunction(()=>window.backoffs===3);
  await page.evaluate(()=>watchToggleFold("rail"));
  await page.clock.fastForward(31000);
  assert.deepEqual(attempts,[3,1,2]);
});

test("small-memory chapter strip loads only visible tiles and releases scrolled images",async t=>{
  const requested=[];
  const page=await chapterRail(t,(request,response)=>{
    requested.push(Number(request.url.split("/")[6]));
    response.writeHead(200,{"Content-Type":"image/jpeg"});
    response.end(jpeg);
  });
  const jpeg=Buffer.from(await page.evaluate(()=>{
    Object.defineProperty(navigator,"deviceMemory",{value:2});
    return document.createElement("canvas").toDataURL("image/jpeg").split(",")[1];
  }),"base64");
  await page.evaluate(()=>render(50));
  await page.waitForFunction(()=>document.querySelectorAll(".watch-chapter-art img").length===3);
  assert.deepEqual(requested.sort((a,b)=>a-b),[0,1,2]);
  await page.evaluate(()=>{const strip=document.querySelector(".watch-chapters");strip.scrollLeft=strip.scrollWidth;});
  await page.waitForSelector('[data-watch-chapter="49"] img');
  assert.equal(await page.locator('[data-watch-chapter="0"] img').count(),0);
  assert.deepEqual(requested.sort((a,b)=>a-b),[0,1,2,47,48,49]);
});

test("deadline frees a stalled chapter slot and late results cannot paint after detach",async t=>{
  const page=await chapterRail(t,(_,response)=>response.end());
  await page.clock.install();
  await page.evaluate(()=>{
    window.calls=[];
    window.fetch=(_,init)=>new Promise((resolve,reject)=>{
      calls.push({signal:init.signal,resolve});
      if(calls.length===1)init.signal.addEventListener("abort",()=>reject(init.signal.reason));
    });
    render(3);
  });
  await page.waitForFunction(()=>calls.length===2);
  await page.clock.fastForward(30100);
  await page.waitForFunction(()=>calls.length===3);
  assert.equal(await page.evaluate(()=>calls[0].signal.aborted),true);
  await page.evaluate(async()=>{
    watchDetach();
    const blob=await new Promise(resolve=>document.createElement("canvas").toBlob(resolve,"image/jpeg"));
    for(const call of calls)call.resolve(new Response(blob));
  });
  await page.clock.fastForward(5000);
  assert.equal(await page.evaluate(()=>calls.every(c=>c.signal.aborted)&&calls.length===3),true);
  assert.equal(await page.locator(".watch-chapter-art img").count(),0);
});

test("scrolling a failed chapter out and back preserves its deadline and retry limit",async t=>{
  const page=await chapterRail(t,(_,response)=>response.end());
  await page.clock.install({time:new Date("2026-01-01T00:00:00Z")});
  await page.clock.pauseAt(new Date("2026-01-01T00:00:01Z"));
  await page.evaluate(async()=>{
    window.IntersectionObserver=class{
      constructor(notify){this.notify=notify;}
      observe(target){window.visible=value=>this.notify([{target,isIntersecting:value}]);}
      disconnect(){}
      unobserve(){}
    };
    window.requests=0;
    window.fetch=async()=>{requests++;return new Response(null,{status:503});};
    render(1);
    visible(true);
  });
  const scroll=()=>page.evaluate(()=>{visible(false);visible(true);});
  for(let i=0;i<5;i++){
    await page.clock.fastForward(500);
    await scroll();
  }
  await page.clock.fastForward(1499);
  assert.equal(await page.evaluate(()=>requests),1);
  await page.clock.fastForward(1);
  assert.equal(await page.evaluate(()=>requests),2);
  await scroll();
  await page.clock.fastForward(8000);
  assert.equal(await page.evaluate(()=>requests),2);
  assert.equal(await page.locator(".watch-art-missing").count(),1);
});
