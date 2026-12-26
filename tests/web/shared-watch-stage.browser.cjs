"use strict";
// Shipped assets in a real browser, intercepted server authority. A Shared
// title begun on its own page plays in that page with the sizes a local title
// has: compact, larger and fullscreen. Layout and ownership only: the decision
// is a fixture and no frame has to decode.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright");
const {test}=require("node:test");
const assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path");
const root=path.resolve(__dirname,"../../crates/plurxd/src/web");
const ref={import_id:"11111111-1111-4111-8111-111111111111",server_id:"22222222-2222-4222-8222-222222222222",catalogue_epoch:"33333333-3333-4333-8333-333333333333",library_id:"7"};
const base=`/shared/imports/${ref.import_id}`;
const revision="a".repeat(64);
const episode=n=>({source:"shared",reference:{...ref,item_id:String(n)},title:`Episode ${n}`,kind:"episode",season_number:1,episode_number:n,show_title:"Harbour",overview:`Synopsis ${n}`,genres:[],art:[]});
const href=n=>`#/shared/item/${ref.import_id}/${ref.server_id}/${ref.catalogue_epoch}/${ref.library_id}/${n}`;

for(const layout of ["classic","catalog","theater","meridian"])test(`a Shared play has the local player's sizes (${layout})`,async()=>{
  const browser=await chromium.launch({headless:true});
  try{
    const page=await browser.newPage({viewport:{width:1440,height:1000}});
    const errors=[],reads=[];page.on("pageerror",e=>errors.push(e.message));
    await page.addInitScript(layout=>{localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_layout",layout);localStorage.setItem("plurx_watch_player_size","compact");},layout);
    await page.route("**/*",async route=>{
      const u=new URL(route.request().url()),p=u.pathname,k=p.replace("/api/v1","");
      if(u.hostname!=="shared.test")return route.abort();
      if(p==="/"||p.startsWith("/assets/")){
        const f=path.join(root,p==="/"?"index.html":p.slice(8));
        return fs.existsSync(f)?route.fulfill({contentType:p==="/"?"text/html":p.endsWith(".css")?"text/css":"text/javascript",body:fs.readFileSync(f)}):route.fulfill({status:404,body:""});
      }
      reads.push(k);
      let data={};
      if(k==="/server")data={name:"Cinema",setup_required:false};
      else if(k==="/me")data={id:1,username:"viewer",is_admin:false};
      else if(k==="/libraries"||k==="/dvr/reminders/due")data=[];
      else if(k==="/shared/libraries")data={libraries:[{...ref,source_name:"Alex"}]};
      else if(k===base+"/libraries")data={...ref,libraries:[{library_id:ref.library_id,name:"Shows",kind:"shows"}]};
      else if(k.startsWith(base+"/items/")){const n=k.split("/").pop();data={item:episode(Number(n)),files:[{file_id:"120",revision,file_base:`/api/v1${base}/files/${"L".repeat(236)}`,reference:{item:{...ref,item_id:n},file_id:"120",revision,lifecycle_generation:1},duration_ms:3600000,width:1920,height:1080,audio_streams:[],subtitle_streams:[]}],watch:{watched:false,position_ms:0,sequence:0},delivery_status:"available",lifecycle_generation:1};}
      return route.fulfill({contentType:"application/json",body:JSON.stringify(data)});
    });
    const state=()=>page.evaluate(()=>{
      const slot=document.getElementById("watch-slot"),larger=document.getElementById("pblarger"),modal=document.getElementById("modal");
      const s=slot?.getBoundingClientRect(),m=modal.getBoundingClientRect(),shown=id=>!!document.getElementById(id)?.getClientRects().length;
      return {mode:WATCH?.mode||null,size:WATCH?.size||null,open:modal.classList.contains("open"),
        larger:larger?.isConnected?larger.textContent:null,fullscreen:shown("pbfs"),width:Math.round(m.width),
        fits:!!s&&Math.abs(s.width-m.width)<2&&Math.abs(s.top-m.top)<2,catalogue:shown("shared-catalogue"),
        title:document.getElementById("watch-title")?.innerText||"",panel:shown("watch-title-panel"),band:shown("watch-band"),
        head:document.getElementById("watch-head")?.innerText||"",hash:location.hash,
        overflow:document.documentElement.scrollWidth>innerWidth};
    });
    // The launch opens the real player frame; the media half is not under test.
    const launch=n=>page.evaluate(n=>{
      const ref=sharedCatalogueRoute(location.hash).reference,reference={...ref,item_id:String(n)};
      const first=!WATCH,meta={title:`Episode ${n}`,kind:"episode",season_number:1,episode_number:n,show_title:"Harbour",overview:`Synopsis ${n}`,
        presentation:{runtime_ms:3600000},sharedReference:reference,...(first?{sharedCrumbs:[{href:"#/shared",label:"Shared libraries"},{label:`Episode ${n}`}]}:{})};
      if(!PLAYER)PLAYER={fileId:"120",meta};else{PLAYER.fileId="120";PLAYER.meta=meta;}
      document.getElementById("modal").classList.add("open");
      const ticket=watchPrepare("120",meta);watchAccept(ticket,PLAYER);
    },n);

    await page.goto("http://shared.test/"+href(1));
    await page.waitForSelector("[data-shared-play]");
    // The number of this Shared file is also a local file's: it must not match.
    await page.evaluate(()=>{WATCH_ITEM_PAGE={item:{id:20,kind:"movie",title:"Local film"},files:[{id:120}],meta:{},runtime:0};});
    await launch(1);
    let s=await state();
    assert.deepEqual([s.mode,s.size,s.larger,s.fullscreen,s.fits],["slot","compact","Larger",true,true],"starts compact in the page, with Larger and fullscreen");
    assert.equal(s.catalogue,false,"the item page steps aside while the picture is up");
    assert.match(s.title,/Episode 1[\s\S]*Harbour · S01E01[\s\S]*Synopsis 1/,"the panel names what is playing");
    assert.match(s.head,/Shared libraries/,"the breadcrumb stays");
    assert.ok(s.panel&&!s.band&&!s.overflow);
    const compact=s.width;
    if(process.env.SHARED_SCREENSHOTS)await page.screenshot({path:path.join(process.env.SHARED_SCREENSHOTS,`${layout}-compact.png`)});

    await page.evaluate(()=>toggleWatchSize());
    s=await state();
    assert.deepEqual([s.mode,s.size,s.larger,s.fits,s.panel,s.band],["slot","wide","Smaller",true,false,true],"Larger fills the page's width");
    assert.ok(s.width>compact*1.2,`${s.width} is larger than ${compact}`);
    if(process.env.SHARED_SCREENSHOTS)await page.screenshot({path:path.join(process.env.SHARED_SCREENSHOTS,`${layout}-wide.png`)});

    await page.evaluate(()=>toggleFullscreen());
    await page.waitForFunction(()=>WATCH.mode==="full");
    await page.evaluate(()=>toggleWatchSize());
    await page.waitForFunction(()=>WATCH?.mode==="slot");
    s=await state();
    assert.deepEqual([s.open,s.size,s.fits],[true,"wide",true],"Smaller leaves fullscreen for the page and keeps playing");

    await page.setViewportSize({width:390,height:900});
    await page.waitForFunction(()=>!document.getElementById("pblarger"));
    s=await state();
    assert.ok(s.fits&&!s.overflow&&s.fullscreen,"a phone gets the inline picture, as for a local title");
    await page.setViewportSize({width:1440,height:1000});

    // The next episode takes the same slot; the address waits for the close.
    await launch(2);
    s=await state();
    assert.deepEqual([s.mode,s.fits,s.hash],["slot",true,href(1)]);
    assert.match(s.title,/Episode 2/);assert.match(s.head,/Shared libraries[\s\S]*Episode 2/);

    await page.evaluate(()=>{PLAYER={fileId:"120"};const report=reportProgress;
      reportProgress=()=>new Promise(resolve=>{window.finishProgress=()=>{reportProgress=report;resolve();};});void closePlayer();});
    s=await state();
    assert.deepEqual([s.catalogue,s.hash,await page.locator("#shared-catalogue button").count()],[true,href(2),0],"no stale buttons while progress saves");
    await page.evaluate(()=>window.finishProgress());
    await page.waitForFunction(()=>document.querySelector("#shared-catalogue h1")?.textContent==="Episode 2");
    s=await state();
    assert.deepEqual([s.open,s.mode,s.catalogue,s.hash,s.head],[false,null,true,href(2),""],"closing returns to the last episode's own page");

    // One episode: the page underneath comes straight back, with no new read.
    const before=reads.filter(r=>r.startsWith(base)).length;
    await launch(2);
    await page.evaluate(()=>{PLAYER={};return closePlayer();});
    s=await state();
    assert.deepEqual([s.open,s.catalogue,s.hash],[false,true,href(2)]);
    assert.equal(reads.filter(r=>r.startsWith(base)).length,before);
    // The page's own Play button reaches the same slot.
    await page.locator("[data-shared-play]").first().click();
    await page.waitForFunction(()=>WATCH?.shared&&document.getElementById("modal").classList.contains("open"));
    s=await state();
    assert.deepEqual([s.mode,s.larger,s.fits,s.catalogue],["slot","Smaller",true,false]);
    assert.match(s.title,/1h 0m left/,"the file's own length stands in for a missing runtime");
    assert.match(s.head,/Shows[\s\S]*Episode 2/,"with the library's own breadcrumb");
    assert.ok(!reads.some(r=>/^\/items\//.test(r)),"never a local item read");
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});
