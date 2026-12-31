"use strict";
// Marquee in a real browser against the shipping assets and an intercepted
// synthetic API (the Meridian harness's shape). Rendered evidence for
// docs/clients/MARQUEE-IMPLEMENTATION.md §5: set MARQUEE_SCREENSHOTS=<dir> to
// keep the captures and a manifest. Native acceptance is separate.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright"),{test}=require("node:test");
const assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path"),cp=require("node:child_process");
const root=path.resolve(__dirname,"../../crates/plurxd/src/web"),output=process.env.MARQUEE_SCREENSHOTS;
const names=["Salt Road","The Quiet Orbit","Glasshouse","Ember Season","Low Winter Sun","Kite Weather","Old Harbour"];
const colours=["#40382a","#2b3a55","#24403b","#4a2f2c","#3d2d46","#2f3f2e","#2d3948"];
const libs=[{id:1,name:"Movies",kind:"movies",item_count:80},{id:2,name:"Shows",kind:"shows",item_count:12},{id:3,name:"Documentaries",kind:"movies",item_count:9},{id:4,name:"Kids — a deliberately long library name",kind:"shows",item_count:6}];
const homeRows={layout:["continue_watching","next_up","watchlist","favorites","recently_added","coming_soon","libraries"].map(key=>({key,kind:"builtin",row_id:null})),rows:{}};
const items=Array.from({length:80},(_,i)=>({id:i+1,library_id:1,kind:"movie",title:names[i%7]+(i>=7?" "+(i+1):""),year:2026-(i%6),resolution:2160,runtime_ms:6480000,overview:"A cartographer returns to a forgotten coast, following a signal that should have faded years ago. The tide keeps the rest.",poster:"/fixture-art/"+(i%7)+".svg",backdrop:"/fixture-art/hero.svg",watch:{position_ms:i<4?1800000:0,duration_ms:6480000,watched:i%4===3}}));
const files=id=>[{id:100+Number(id),filename:"Salt Road (2026).mkv",available:true,duration_ms:6480000,video_codec:"hevc",width:3840,height:2160,bit_depth:10,color_transfer:"smpte2084",size:1024,
 audio_streams:[{index:1,language:"eng",codec:"eac3",channels:6,title:"English"},{index:2,language:"fra",codec:"aac",channels:2}],subtitle_streams:[{index:3,language:"eng",codec:"subrip",text:true}],
 playback_defaults:{audio:{selected_index:1},subtitle:{selected_index:null}},subtitle_generation_enabled:true,vod_index_status:"indexed"}];
const art=i=>`<svg xmlns="http://www.w3.org/2000/svg" width="400" height="600" viewBox="0 0 400 600"><rect width="400" height="600" fill="${colours[i%7]}"/><circle cx="60" cy="560" r="150" fill="#fff" fill-opacity=".07"/><text x="28" y="70" fill="#eeeff2" font-family="sans-serif" font-size="38" font-weight="700">${names[i%7]}</text></svg>`;
const hero=`<svg xmlns="http://www.w3.org/2000/svg" width="1600" height="900"><rect width="1600" height="900" fill="#2b3a55"/><circle cx="1300" cy="200" r="160" fill="#e8b04a" fill-opacity=".35"/><path d="M0 900L500 420 900 700 1300 380 1600 900Z" fill="#16181d"/></svg>`;
const now=Date.now();
const node=(n,leader,role="voter")=>({node_id:"node-"+n,hostname:"node-"+n,raft_id:n,advertised_host:"10.42.0."+n,is_voter:role==="voter",role,is_leader:leader,reachable:n!==3,last_seen_at:now-(n===3?90000:2000),apply_lag_entries:n===3?412:0,active_media_sessions:n===2?2:0,bounded_read_ready:true});
const cluster={local_node_id:"node-1",nodes:[node(1,true),node(2,false),node(3,false)]};
const clusterOps=()=>({schema_version:1,observed_at_unix_ms:Date.now(),membership:{local_node_id:"node-1",availability:"high_availability",nodes:cluster.nodes.map(n=>({node_id:n.node_id,hostname:n.hostname,is_voter:true,role:"voter"})),replication:{health:"healthy"},capacity:{voting_nodes:3,voting_failure_tolerance:1},protocol:{},recovery:{required:false}},
 nodes:cluster.nodes.map(n=>({membership:{node_id:n.node_id,hostname:n.hostname,is_voter:true,role:"voter"},observation:"answered",sample_age_ms:400,status:{build:"2026.12.06",process:{live:true},serving:{ready:true},raft:{is_leader:n.is_leader,current_term:41,apply_lag_entries:n.apply_lag_entries,sample_valid:true,watermark_valid:true,applied_index:9120,commit_index:9120},media:{local_active_sessions:n.active_media_sessions,drained:n.active_media_sessions===0}}})),
 verdict:{safe_to_restart_one:true,candidate_node_id:"node-3",blockers:[],warnings:[]},maintenance:[]});
async function fixture(browser,options={}){
 const page=await browser.newPage({viewport:options.viewport||{width:1440,height:1000},hasTouch:!!options.tv||!!options.touch,isMobile:!!options.touch,reducedMotion:options.motion||"reduce"});
 const errors=[],requests=[];page.on("pageerror",e=>errors.push(e.message));
 await page.addInitScript(options=>{localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_layout",options.layout||"marquee");localStorage.setItem("plurx_theme",options.theme||"marquee");localStorage.setItem("plurx_appearance",options.mode||"dark");localStorage.setItem("plurx_library_view","grid");localStorage.setItem("plurx_perpage","50");},options);
 if(options.tv)await page.addInitScript(()=>{const real=window.matchMedia.bind(window);window.matchMedia=q=>q==="(pointer: none)"?{matches:true,media:q,addEventListener(){},removeEventListener(){},addListener(){},removeListener(){}}:real(q);});
 await page.route("**/*",async route=>{
  const u=new URL(route.request().url()),p=u.pathname,key=p.replace("/api/v1","");
  if(u.hostname!=="marquee.test")return route.abort();
  if(p==="/"||p.startsWith("/assets/")){
   const file=path.join(root,p==="/"?"index.html":p.slice(8));if(!fs.existsSync(file))return route.fulfill({status:404,body:""});
   const type=p==="/"?"text/html":p.endsWith(".css")?"text/css":p.endsWith(".png")?"image/png":"text/javascript";
   return route.fulfill({contentType:type,body:fs.readFileSync(file)});
  }
  if(p.startsWith("/fixture-art/"))return route.fulfill({contentType:"image/svg+xml",body:p.includes("hero")?hero:art(Number(p.split("/").pop().split(".")[0])||0)});
  requests.push({key,method:route.request().method(),at:Date.now()});
  let data={};
  if(key==="/server")data={name:"Cinema",version:"Marquee synthetic preview",setup_required:false,cluster_enabled:true};
  else if(key==="/me")data={id:1,username:options.admin?"Administrator":"Viewer",is_admin:!!options.admin};
  else if(key==="/features")data={live_tv:true,recordings:true,library_channels:true,shared_libraries:true};
  else if(key==="/libraries")data=options.libs||libs;
  else if(key==="/hubs")data={continue_watching:items.slice(0,4),next_up:items.slice(6,12),recently_added:items.slice(12,24)};
  else if(key==="/home/rows")data=homeRows;
  else if(key==="/home/previews")data={libraries:(options.libs||libs).map(l=>({library:l,items:items.slice(0,12).map(i=>({...i,library_id:l.id})),total:80}))};
  else if(key==="/coming-soon")data={configured:false,entries:[]};
  else if(/^\/libraries\/\d+\/items$/.test(key))data={items,total:items.length};
  else if(/^\/items\/\d+$/.test(key)){const item=items.find(i=>i.id===Number(key.split("/")[2]));data={item,files:files(item.id),ancestors:[],children:[]};}
  else if(key==="/search")data={items,total:items.length};
  else if(key==="/dvr/reminders/due")data=[];
  else if(options.liveTv&&key==="/live-tv/channels")data={channels:options.liveTv.channels,protocols:[1,2],freshness:"fresh"};
  else if(options.liveTv&&key==="/live-tv/guide")data={source:"xmltv",freshness:"fresh",channels:options.liveTv.guide};
  else if(key==="/dvr/overview")data={counts:{},active:[],availability:"complete"};
  else if(key==="/activity")data={streams:2,scanning:0};
  else if(key==="/cluster/nodes")data=cluster;
  else if(key==="/cluster/status")data=clusterOps();
  else if(key==="/system/logs")data=[];
  else if(key==="/cluster/features")return route.fulfill({status:404,contentType:"application/json",body:JSON.stringify({error:"not found"})});
  return route.fulfill({contentType:"application/json",body:JSON.stringify(data)});
 });
 return {page,errors,requests};
}
function assertClean(errors){assert.deepEqual(errors,[],"shipping app has no script errors");}
const fits=page=>page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth);
async function capture(page,id,metadata){
 if(!output)return;
 fs.mkdirSync(output,{recursive:true});await page.screenshot({path:path.join(output,id+".png"),fullPage:!!metadata.fullPage});
 const manifestPath=path.join(output,"manifest.json"),manifest=fs.existsSync(manifestPath)?JSON.parse(fs.readFileSync(manifestPath)):[];
 manifest.push({id,sourceCommit:cp.execFileSync("git",["rev-parse","HEAD"],{encoding:"utf8"}).trim(),sourceDirty:!!cp.execFileSync("git",["status","--porcelain"],{encoding:"utf8"}).trim(),platform:"web shipping assets / synthetic API fixture",viewport:page.viewportSize(),runtime:"Chromium "+page.context().browser().version(),route:new URL(page.url()).hash,...metadata,screenshot:id+".png",reproduction:"MARQUEE_SCREENSHOTS=<output> node --test tests/web/marquee.browser.cjs"});
 fs.writeFileSync(manifestPath,JSON.stringify(manifest,null,2)+"\n");
}
test("Marquee shell switches sidebar, icon rail and bottom bar at 1200 and 840 px",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  for(const [width,shape] of [[1440,"sidebar"],[1200,"sidebar"],[1199,"rail"],[1024,"rail"],[840,"rail"],[839,"bar"],[390,"bar"],[320,"bar"]]){
   const {page,errors}=await fixture(browser,{viewport:{width,height:900},admin:true});
   await page.goto("http://marquee.test/#/");await page.waitForSelector(".mq-home [data-remote-item]");
   const state=await page.evaluate(()=>{const side=document.querySelector(".mq-side"),bottom=document.querySelector(".mq-bottom");const r=side.getBoundingClientRect();return {side:getComputedStyle(side).display!=="none"?r.width:0,bottom:getComputedStyle(bottom).display!=="none",label:getComputedStyle(side.querySelector(".mq-link .mq-label")).display!=="none"};});
   if(shape==="sidebar"){assert.ok(state.side>=220&&state.side<=240,width+" sidebar width "+state.side);assert.equal(state.bottom,false);}
   if(shape==="rail"){assert.ok(state.side>=72&&state.side<=96,width+" rail width "+state.side);assert.equal(state.bottom,false);}
   if(shape==="bar"){assert.equal(state.side,0,width+" sidebar hidden");assert.equal(state.bottom,true,width+" bottom bar");}
   assert.equal(await fits(page),true,"Home fits "+width);
   assert.equal(await page.evaluate(()=>document.querySelector(".mq-home .section")?.textContent.trim().toLowerCase().startsWith("continue watching")),true,"Continue watching leads Home");
   const order=await page.evaluate(()=>Array.from(document.querySelectorAll("#marquee-nav [data-marquee-destination],#marquee-nav [data-marquee-search]")).map(e=>e.textContent.trim()));
   assert.deepEqual(order,["Home","Movies","Shows","Shared libraries","Live TV","Recordings","Library channels","Search"]);
   if([1440,1024,390].includes(width))await capture(page,`home-dark-${width}`,{layout:"marquee",theme:"marquee",appearance:"dark",rendering:"Main (TV home composition on web) / web-library shell"});
   assertClean(errors);await page.close();
  }
 }finally{await browser.close();}
});
// Read the result of native focus scrolling. Locator actions that scroll the
// target into view before checking it would repair the very failure under test.
async function checkFocus(page,selector){
 const state=await page.evaluate(async()=>{
  await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)));
  const el=document.activeElement,style=getComputedStyle(el),box=el.getBoundingClientRect();
  const ring=Math.max(0,parseFloat(style.outlineWidth)+parseFloat(style.outlineOffset));
  const clip=el.closest(".rowscroll,.settabs")?.getBoundingClientRect();
  const top=document.querySelector(".mq-top"),bottom=document.querySelector(".mq-bottom");
  const floor=getComputedStyle(top).position==="sticky"?top.getBoundingClientRect().bottom:0;
  const ceiling=bottom.clientHeight?bottom.getBoundingClientRect().top:innerHeight;
  const clear=box.left-ring>=Math.max(0,clip?.left??0)&&box.right+ring<=Math.min(innerWidth,clip?.right??innerWidth)
   &&box.top-ring>=Math.max(floor,clip?.top??0)&&box.bottom+ring<=Math.min(ceiling,clip?.bottom??innerHeight);
  const label=el.querySelector(".meta")?.getBoundingClientRect()||box;
  const hit=[box.left+5,box.x+box.width/2,box.right-5].every(x=>
   [box.y+box.height/2,label.y+label.height/2].every(y=>el.contains(document.elementFromPoint(x,y))));
  return {name:el.getAttribute("aria-label")||el.innerText||el.tagName,box:box.toJSON(),ring,clear,hit,
   outlined:el.matches(":focus-visible")&&style.outlineStyle!=="none"};
 });
 const expected=typeof selector==="string"?page.locator(selector):selector;
 assert.ok(await expected.evaluate(el=>el===document.activeElement),selector+" expected, focused "+state.name);
 assert.ok(state.outlined&&state.clear&&state.hit,JSON.stringify(state));
}
test("Marquee Home keeps keyboard focus clear of both rail arrows",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors}=await fixture(browser,{viewport:{width:1440,height:844},admin:true});
  await page.goto("http://marquee.test/#/");
  const rail='.mq-home [data-home-slot="recently_added"]',cards=page.locator(rail+" .poster");
  const left=page.locator(rail+" .railarrow.l"),right=page.locator(rail+" .railarrow.r");
  await right.waitFor();
  const count=await cards.count();
  assert.equal(count,12);
  await cards.first().focus();
  for(let i=1;i<count;i++){
   await page.keyboard.press("Tab");
   await checkFocus(page,rail+" .poster:nth-child("+(i+1)+")");
  }
  await left.waitFor();
  for(let i=count-2;i>=0;i--){
   await page.keyboard.press("Shift+Tab");
   await checkFocus(page,rail+" .poster:nth-child("+(i+1)+")");
  }
  await right.click();
  await left.click();
  await left.waitFor({state:"hidden"});
  assertClean(errors);
 }finally{await browser.close();}
});
test("Marquee Home reaches rail arrows by Tab and hands off focus at each limit",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors}=await fixture(browser);
  await page.goto("http://marquee.test/#/");
  const rail='.mq-home [data-home-slot="recently_added"]';
  const left=page.locator(rail+" .railarrow.l"),right=page.locator(rail+" .railarrow.r");
  await right.waitFor();
  await page.locator('[data-home-slot="next_up"] .poster').last().focus();
  await page.keyboard.press("Tab");
  await checkFocus(page,rail+" .railarrow.r");
  await page.keyboard.press("Enter");
  await right.waitFor({state:"hidden"});
  await checkFocus(page,rail+" .railarrow.l");
  await page.keyboard.press("Tab");
  assert.equal(await page.locator(rail+" :focus").count(),0);
  await page.keyboard.press("Shift+Tab");
  await checkFocus(page,rail+" .railarrow.l");
  await page.keyboard.press("Space");
  await left.waitFor({state:"hidden"});
  await checkFocus(page,rail+" .railarrow.r");
  await page.keyboard.press("Tab");
  await checkFocus(page,rail+" .poster:first-child");
  await page.setViewportSize({width:640,height:844});
  const short='.mq-home [data-home-slot="next_up"]';
  const arrow=page.locator(short+" .railarrow.r");
  await arrow.waitFor();
  // Focusing the last poster scrolls its row, which then gains a Scroll left
  // button. That comes before the next row.
  const above='.mq-home [data-home-slot="continue_watching"]';
  await page.locator(above+" .poster").last().focus();
  await page.locator(above+" .railarrow.l").waitFor();
  await page.keyboard.press("Tab");
  await checkFocus(page,above+" .railarrow.l");
  await page.keyboard.press("Tab");
  await checkFocus(page,arrow);
  // A Coming soon row can mix unlinked entries with actual destinations.
  await page.locator(short+" .poster").first().evaluate(el=>{
   const info=document.createElement("div");info.className="poster";info.textContent="Coming soon";el.replaceWith(info);
  });
  await page.setViewportSize({width:1800,height:844});
  await arrow.waitFor({state:"hidden"});
  await checkFocus(page,short+" .poster:nth-child(2)");
  assertClean(errors);
 }finally{await browser.close();}
});
test("Marquee resize keeps a focused poster and settings tab visible across 1200px",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors}=await fixture(browser,{viewport:{width:1199,height:844},admin:true});
  for(const [route,selector] of [["/",'.mq-home [data-home-slot="recently_added"] .poster'],["/settings/cluster",".settabs .settab"]]){
   await page.goto("http://marquee.test/#"+route);
   if(route!=="/")await page.waitForSelector("#cluster-nodes .clnodetable");
   const controls=page.locator(selector);
   await controls.first().focus();
   // Stop on the first control brought to the trailing edge by Tab.
   const strip=page.locator(route==="/"?'.mq-home [data-home-slot="recently_added"] .rowscroll':".settabs");
   let index=0;
   while(index+1<await controls.count()&&await strip.evaluate(el=>el.scrollLeft===0)){
    await page.keyboard.press("Tab");
    index++;
   }
   assert.ok(await strip.evaluate(el=>el.scrollLeft>0),selector+" overflows");
   const focused=controls.nth(index);
   for(const width of [1199,1200,1199]){
    await page.setViewportSize({width,height:844});
    await checkFocus(page,focused);
   }
  }
  const tv=await fixture(browser,{tv:true,admin:true,viewport:{width:1280,height:720}});
  await tv.page.goto("http://marquee.test/#/settings/cluster");
  await tv.page.waitForSelector("#cluster-nodes .clnodetable");
  await tv.page.keyboard.press("Tab");
  const tabs=tv.page.locator(".settabs .settab");
  await tabs.first().focus();
  await checkFocus(tv.page,tabs.first());
  assertClean(tv.errors);
  await tv.page.close();
  assertClean(errors);
 }finally{await browser.close();}
});
test("Marquee Home fits XL posters between hover arrows after resizing to 320px",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors}=await fixture(browser,{viewport:{width:390,height:844}});
  await page.addInitScript(()=>localStorage.setItem("plurx_iconsize","xl"));
  await page.goto("http://marquee.test/#/");
  const rail='.mq-home [data-home-slot="recently_added"]',cards=page.locator(rail+" .poster");
  await page.locator(rail+" .railarrow.r").waitFor();
  await cards.first().focus();
  await page.keyboard.press("Tab");
  await checkFocus(page,cards.nth(1));
  assert.equal(await cards.nth(1).evaluate(el=>el.offsetWidth),226);
  await page.setViewportSize({width:320,height:844});
  await checkFocus(page,cards.nth(1));
  await page.keyboard.press("Tab");
  await checkFocus(page,cards.nth(2));
  await page.keyboard.press("Shift+Tab");
  await checkFocus(page,cards.nth(1));
  assertClean(errors);
 }finally{await browser.close();}
});
test("Marquee TV remote keeps the complete Home poster ring inside the strip",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  for(const motion of ["reduce","no-preference"]){
   const {page,errors}=await fixture(browser,{tv:true,motion,viewport:{width:1280,height:960}});
   if(motion==="no-preference")await page.addInitScript(()=>localStorage.setItem("plurx_iconsize","xl"));
   await page.goto("http://marquee.test/#/");
   const rail='.mq-home [data-home-slot="recently_added"]';
   await page.waitForSelector(rail+" .poster");
   await page.keyboard.press("Tab");
   assert.equal(await page.evaluate(()=>CinemaRemote.focusById("item:13")),"applied");
   for(let id=13;id<=24;id++){
    if(id>13)assert.equal(await page.evaluate(()=>CinemaRemote.dispatch({type:"navigate",direction:"right"},CinemaRemote.snapshot())),"applied");
    if(motion==="no-preference")await page.evaluate(()=>Promise.all(document.activeElement.getAnimations().map(a=>a.finished)));
    await checkFocus(page,rail+' [data-remote-item="'+id+'"].cinema-remote-focus');
   }
   assert.ok(await page.locator(rail+" .rowscroll").evaluate(el=>el.scrollLeft>0));
   assertClean(errors);await page.close();
  }
 }finally{await browser.close();}
});
test("Marquee TV remote clears the sticky header when moving back up Home rows",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors}=await fixture(browser,{tv:true,viewport:{width:1280,height:720}});
  await page.addInitScript(()=>localStorage.setItem("plurx_iconsize","xl"));
  await page.goto("http://marquee.test/#/");
  await page.waitForSelector('.mq-home [data-home-slot="recently_added"] .poster');
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(()=>CinemaRemote.focusById("item:3")),"applied");
  // Return to Next up while its poster is above the viewport and a sticky
  // navigation link is nearer, straight above. Fonts move the links, so put
  // one there.
  for(const [direction,id] of [["down",9],["down",15],["up",9]]){
   const poster=page.locator('.mq-home [data-remote-item="'+id+'"]').first();
   if(direction==="up"){
    assert.ok(await poster.evaluate(el=>el.getBoundingClientRect().top<0));
    assert.ok(await poster.evaluate(el=>{
     const middle=e=>{const b=e.getBoundingClientRect();return [b.left+b.width/2,b.top+b.height/2];};
     const tabs=document.querySelector(".mq-tabs"),link=tabs.querySelector('a[href="#/library/2"]');
     tabs.style.translate=middle(document.activeElement)[0]-middle(link)[0]+"px";
     return Math.abs(middle(link)[0]-middle(el)[0])<1&&middle(link)[1]>middle(el)[1];
    }),"the link is nearer than the poster");
   }
   assert.equal(await page.evaluate(direction=>CinemaRemote.dispatch({type:"navigate",direction},CinemaRemote.snapshot()),direction),"applied");
   await checkFocus(page,poster);
  }
  await page.evaluate(()=>marqueeSearch());
  await page.waitForSelector(".mq-search-open #q");
  assert.equal(await page.evaluate(()=>CinemaRemote.focusById("item:15")),"applied");
  await checkFocus(page,page.locator('.mq-home [data-remote-item="15"]').first());
  assert.equal(await page.evaluate(()=>CinemaRemote.dispatch({type:"navigate",direction:"up"},CinemaRemote.snapshot())),"applied");
  await checkFocus(page,page.locator('.mq-home [data-remote-item="9"]').first());
  // With no row left above, Up reaches the navigation.
  for(let i=0;i<4&&!await page.evaluate(()=>!!document.activeElement.closest(".mq-top"));i++)
   assert.equal(await page.evaluate(()=>CinemaRemote.dispatch({type:"navigate",direction:"up"},CinemaRemote.snapshot())),"applied");
  assert.ok(await page.evaluate(()=>!!document.activeElement.closest(".mq-top")),"Up reaches the navigation from the first row");
  assertClean(errors);
 }finally{await browser.close();}
});
test("TV remote Up never stops under a header on the way to it",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  for(const layout of ["classic","theater","meridian","marquee"])for(const height of [720,1080])for(const right of [0,4]){
   const {page,errors}=await fixture(browser,{tv:true,layout,theme:"midnight",viewport:{width:height*16/9,height}});
   await page.goto("http://marquee.test/#/library/1");await page.waitForSelector("#libbody [data-remote-item]");
   await page.keyboard.press("Tab");
   assert.equal(await page.evaluate(()=>CinemaRemote.focusById("item:1")),"applied");
   const step=async direction=>{
    assert.equal(await page.evaluate(direction=>CinemaRemote.dispatch({type:"navigate",direction},CinemaRemote.snapshot()),direction),"applied");
    return page.evaluate(()=>{
     const el=document.activeElement,b=el.getBoundingClientRect(),hit=document.elementFromPoint(b.left+b.width/2,b.top+b.height/2);
     let bar=false;for(let at=el;at;at=at.parentElement)bar||=/^(sticky|fixed)$/.test(getComputedStyle(at).position);
     return {name:el.innerText.trim().slice(0,30),top:b.top,seen:el.contains(hit),bar};
    });
   };
   for(const direction of ["down","down",...Array(right).fill("right")])await step(direction);
   let at={};
   for(let i=0;i<8&&!at.bar;i++){at=await step("up");assert.ok(at.seen,`${layout} ${height}: ${JSON.stringify(at)}`);}
   assert.ok(at.bar,`${layout} ${height}: Up reaches the header, stopped at ${JSON.stringify(at)}`);
   assertClean(errors);await page.close();
  }
 }finally{await browser.close();}
});
test("Marquee Cluster restores the log filter without scrolling on a status repaint",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors}=await fixture(browser,{viewport:{width:390,height:844},touch:true,admin:true});
  await page.goto("http://marquee.test/#/settings/cluster");
  await page.waitForSelector("#cluster-nodes .clnodetable");
  await page.locator("#cllogfilter").fill("worker");
  await page.evaluate(()=>document.getElementById("cluster-nodes").scrollIntoView({block:"start"}));
  const before=await page.evaluate(()=>scrollY);
  assert.ok(await page.evaluate(()=>document.activeElement.getBoundingClientRect().top>innerHeight));
  const original=await page.locator("#cluster-nodes").elementHandle();
  await page.evaluate(()=>refreshClusterOperations());
  assert.ok(await original.evaluate(el=>!el.isConnected),"status repainted the node table");
  assert.deepEqual(await page.evaluate(()=>[document.activeElement.id,document.activeElement.value,scrollY]),["cllogfilter","worker",before]);
  assertClean(errors);
 }finally{await browser.close();}
});
test("Marquee Cluster keeps keyboard focus between compact navigation bars",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors}=await fixture(browser,{viewport:{width:390,height:844},touch:true,admin:true});
  await page.goto("http://marquee.test/#/settings/cluster");
  await page.waitForSelector("#cluster-nodes .clnodetable");
  await page.locator(".settab").first().focus();
  for(const [key,end] of [["Tab","#cllogbox"],["Shift+Tab",".settab:first-of-type"]]){
   let reached=false;
   for(let i=0;i<80&&!reached;i++){
    await page.keyboard.press(key);
    await checkFocus(page,"#main :focus");
    reached=await page.evaluate(selector=>document.activeElement.matches(selector),end);
   }
   assert.ok(reached,key+" reached "+end);
  }
  assertClean(errors);
 }finally{await browser.close();}
});
test("library, item and Cluster settings render in dark and light at desktop and phone widths",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  for(const mode of ["dark","light"])for(const width of [1440,390]){
   const {page,errors}=await fixture(browser,{viewport:{width,height:width>800?1000:844},mode,admin:true,touch:width<800});
   await page.goto("http://marquee.test/#/library/1");await page.waitForSelector("#libbody [data-remote-item]");
   assert.equal(await fits(page),true,`library fits ${mode} ${width}`);
   assert.equal(await page.evaluate(()=>document.querySelector('#marquee-nav a[href="#/library/1"]')?.getAttribute("aria-current")),"page","library is the current destination");
   await capture(page,`library-${mode}-${width}`,{layout:"marquee",theme:"marquee",appearance:mode,rendering:"web-library"});
   await page.goto("http://marquee.test/#/item/1");await page.waitForSelector(".mq-detail .btnplay");
   assert.equal(await fits(page),true,`item fits ${mode} ${width}`);
   const order=await page.evaluate(()=>Array.from(document.querySelector(".mq-detail .dhead").children).map(e=>e.matches("h1")?"title":e.matches(".chips")?"meta":e.matches(".mq-pills")?"pills":e.matches(".actions")?"actions":e.matches(".mq-selection")?"selection":e.matches(".overview")?"synopsis":e.matches(".mq-tech")?"technical":null).filter(Boolean));
   assert.deepEqual(order.filter((v,i,a)=>a.indexOf(v)===i),["title","meta","pills","actions","selection","synopsis","technical"],"contract §5 hierarchy");
   assert.equal(await page.evaluate(()=>document.querySelector(".mq-tech").open),false,"technical detail is not inline");
   await capture(page,`item-${mode}-${width}`,{layout:"marquee",theme:"marquee",appearance:mode,rendering:"tv-detail / phone-detail hierarchy"});
   await page.goto("http://marquee.test/#/settings/cluster");await page.waitForSelector("#cluster-nodes .clnodetable");
   assert.equal(await fits(page),true,`cluster fits ${mode} ${width}`);
   assert.equal(await page.evaluate(()=>Array.from(document.querySelectorAll(".settab .setn")).some(n=>getComputedStyle(n).display!=="none")),width>=1200,`settings tab notes shown only on the desktop sidebar (${width})`);
   await page.locator('.clnodebtn[data-node="node-2"]').click();
   assert.equal(await page.evaluate(()=>!document.getElementById("cldrawer-node-2").hidden),true,"a node expands in place");
   await capture(page,`cluster-${mode}-${width}`,{layout:"marquee",theme:"marquee",appearance:mode,rendering:"web-cluster",fullPage:true});
   assertClean(errors);await page.close();
  }
 }finally{await browser.close();}
});
test("the selection line opens the existing picker and follows its value",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors,requests}=await fixture(browser);await page.goto("http://marquee.test/#/item/1");await page.waitForSelector(".mq-selection");
  // The shell reads the recorder half a second after the page loads. Let that
  // last startup read go out first, or a slow machine counts it below.
  for(const deadline=Date.now()+15000;!requests.some(r=>r.key==="/dvr/overview");){assert.ok(Date.now()<deadline,"the shell read the recorder");await page.waitForTimeout(25);}
  assert.match(await page.locator(".mq-selection").innerText(),/Audio\s+Default · .*Subtitles\s+Default · Off/s);
  const before=requests.length;
  await page.locator(".mq-selection").click();
  assert.equal(await page.evaluate(()=>document.querySelector(".mq-tech").open&&document.activeElement.matches('.mq-tech .preplay select')),true,"picker opened and focused");
  await page.selectOption('select[id^="pp-s-"]',"-1");
  assert.match(await page.locator(".mq-selection").innerText(),/Subtitles\s+Off/);
  assert.equal(await page.evaluate(()=>!!PREPLAY&&Object.values(PREPLAY).some(s=>s&&s.subtitle===-1)),true,"the shared picker owns the choice");
  assert.equal(requests.slice(before).filter(r=>r.key!=="/activity").length<=1,true,"no fetch from the selection line itself");
  assertClean(errors);
 }finally{await browser.close();}
});
test("switching into and out of Marquee keeps owners and leaves no residue",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors,requests}=await fixture(browser,{layout:"classic",theme:"classic"});await page.goto("http://marquee.test/#/library/1");await page.waitForSelector("#libbody [data-remote-item]");
  await page.evaluate(()=>{LIB_FIND="Salt";LIB_PER=5;LIB_PAGE_AT=1;LIB_VIEW.draw(true);window.retained={main:document.getElementById("main"),body:document.getElementById("libbody"),view:LIB_VIEW,generation:PAGE_RENDER_GENERATION,hash:location.hash,history:history.length,card:document.querySelector("#libbody [data-remote-item]")};});
  await page.locator("#libbody [data-remote-item]").first().focus();
  const items=requests.filter(r=>r.key.includes("/items")).length,activity=requests.filter(r=>r.key==="/activity").length;
  for(const layout of ["marquee","meridian","marquee","classic","marquee","catalog"]){
   const state=await page.evaluate(layout=>{setLayout(layout);return {same:retained.main===document.getElementById("main")&&retained.body===document.getElementById("libbody")&&retained.view===LIB_VIEW,generation:PAGE_RENDER_GENERATION===retained.generation,hash:location.hash===retained.hash,history:history.length===retained.history,find:LIB_FIND,page:LIB_PAGE_AT,focused:document.activeElement===retained.card,shells:document.querySelectorAll("[data-layout-shell]").length};},layout);
   assert.ok(state.same&&state.generation&&state.hash&&state.history,layout+" keeps the route owners");
   assert.equal(state.find,"Salt");assert.equal(state.page,1);assert.equal(state.focused,true,layout+" keeps focus");assert.equal(state.shells,1);
  }
  assert.equal(requests.filter(r=>r.key.includes("/items")).length,items,"no refetch on layout change");
  assert.equal(requests.filter(r=>r.key==="/activity").length,activity,"no extra activity poll on layout change");
  await page.evaluate(()=>setLayout("classic"));
  assert.equal(await page.evaluate(()=>document.querySelectorAll(".mq-shell,.mq-side,.mq-bottom,.mq-top").length),0,"no Marquee chrome left");
  assert.equal(await page.evaluate(()=>!!document.querySelector("header.top")),true,"Classic header restored");
  await page.evaluate(()=>{setTheme("marquee");setTheme("classic");});
  assert.equal(await page.evaluate(()=>getComputedStyle(document.documentElement).getPropertyValue("--text-3").trim()),"","palette residue removed");
  assertClean(errors);
 }finally{await browser.close();}
});
test("item switches keep PREPLAY and the exact subtitle panel through Marquee",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors,requests}=await fixture(browser,{layout:"classic"});await page.goto("http://marquee.test/#/item/1");await page.waitForSelector(".btnplay");
  await page.evaluate(()=>{setPrePlay(101,"subtitle","-1");window.preplay=PREPLAY;window.itemPage=WATCH_ITEM_PAGE;const version=document.querySelector(".version");const panel=document.createElement("div");panel.id="subtitle-generate-101";panel._subtitleGeneration={running:true};version.append(panel);window.subtitlePanel=panel;});
  const before=requests.filter(r=>/^\/items\/\d+$/.test(r.key)).length;
  for(const layout of ["marquee","meridian","marquee","classic"]){await page.evaluate(layout=>setLayout(layout),layout);assert.equal(await page.evaluate(()=>PREPLAY===window.preplay&&WATCH_ITEM_PAGE===window.itemPage&&document.getElementById("subtitle-generate-101")===window.subtitlePanel&&window.subtitlePanel._subtitleGeneration.running),true,layout);}
  assert.equal(requests.filter(r=>/^\/items\/\d+$/.test(r.key)).length,before);assertClean(errors);
 }finally{await browser.close();}
});
test("TV surface uses a centred top tab pill with Settings trailing",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors}=await fixture(browser,{tv:true,admin:true,viewport:{width:1920,height:1080}});
  await page.goto("http://marquee.test/#/");await page.waitForSelector(".mq-home [data-remote-item]");
  const state=await page.evaluate(()=>{const tabs=document.querySelector(".mq-tabs").getBoundingClientRect(),settings=document.querySelector(".mq-tv-settings").getBoundingClientRect();return {surface:document.querySelector("[data-layout-shell]").dataset.marqueeSurface,side:getComputedStyle(document.querySelector(".mq-side")).display,centre:Math.abs((tabs.left+tabs.right)/2-innerWidth/2),trailing:settings.left>tabs.right,labels:Array.from(document.querySelectorAll(".mq-tabs .mq-tab")).map(e=>e.textContent.trim())};});
  assert.equal(state.surface,"tv");assert.equal(state.side,"none");assert.ok(state.centre<24,"pill centred ("+state.centre+")");assert.equal(state.trailing,true);
  assert.deepEqual(state.labels.slice(0,3),["Home","Movies","Shows"]);
  await page.keyboard.press("Tab");
  await capture(page,"tv-home-dark",{layout:"marquee",theme:"marquee",appearance:"dark",rendering:"Main (web TV surface)",focus:"browser focus; not native focus"});
  await page.goto("http://marquee.test/#/item/1");await page.waitForSelector(".mq-detail .btnplay");
  await capture(page,"tv-item-dark",{layout:"marquee",theme:"marquee",appearance:"dark",rendering:"tv-detail (web TV surface)"});
  assertClean(errors);
 }finally{await browser.close();}
});
test("phone Libraries sheet opens from the bottom bar and Escape closes it",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors}=await fixture(browser,{viewport:{width:390,height:844},touch:true,admin:true});
  await page.goto("http://marquee.test/#/");await page.waitForSelector(".mq-home [data-remote-item]");
  await page.locator(".mq-bottom [data-marquee-sheet]").click();
  assert.equal(await page.evaluate(()=>getComputedStyle(document.querySelector(".mq-side")).display!=="none"&&document.querySelector(".mq-side").contains(document.activeElement)),true);
  await capture(page,"phone-sheet-dark",{layout:"marquee",theme:"marquee",appearance:"dark"});
  await page.keyboard.press("Escape");
  assert.equal(await page.evaluate(()=>getComputedStyle(document.querySelector(".mq-side")).display),"none");
  assert.equal(await page.evaluate(()=>document.body.style.overflow),"");
  await page.locator(".mq-bottom [data-marquee-search]").click();
  assert.equal(await page.evaluate(()=>document.activeElement.id==="q"&&document.getElementById("q").getClientRects().length>0),true,"search visible and focused");
  assertClean(errors);
 }finally{await browser.close();}
});
test("player title bar carries quality pills and the playback-method badge (synthetic PLAYER)",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  for(const mode of ["dark","light"]){
   const {page,errors}=await fixture(browser,{mode});await page.goto("http://marquee.test/#/item/1");await page.waitForSelector(".mq-detail .btnplay");
   // No media is started: the player's own state object is stood in for, the
   // modal shown and the chrome revealed, which is all the row reads.
   await page.evaluate(()=>{PLAYER={method:"transcode",reasons:["client can't decode Dolby Vision Profile 7"],source:{width:3840,height:2160,video_codec:"hevc"},audio:[{codec:"eac3",channels:6}],curAudio:0};document.getElementById("playTitle").textContent="Salt Road";document.getElementById("modal").classList.add("open");const p=document.getElementById("player");p.classList.add("idle");p.classList.remove("idle");});
   await page.waitForSelector("#mq-pfacts .mq-method");
   const facts=await page.evaluate(()=>({text:document.getElementById("mq-pfacts").innerText,beside:document.getElementById("playTitle").nextElementSibling.id}));
   assert.match(facts.text,/Transcode/);assert.match(facts.text,/Dolby Vision Profile 7/);assert.match(facts.text,/4K|2160/);assert.equal(facts.beside,"mq-pfacts");
   // A transcode is delivery information: the role's colour, not the warning's.
   const tint=await page.evaluate(()=>{const badge=document.querySelector("#mq-pfacts .mq-method"),probe=document.createElement("i");document.body.append(probe);
    const role=name=>{probe.style.color=`var(${name})`;return getComputedStyle(probe).color;};
    const out={badge:getComputedStyle(badge).color,info:role("--info"),warn:role("--warn")};probe.remove();return out;});
   assert.equal(tint.badge,tint.info);assert.notEqual(tint.badge,tint.warn);
   // The badge's taller hit area (10 px above and below) reaches no other
   // control, and a viewer on the badge stays on it when its words change.
   const reach=await page.evaluate(()=>{const b=document.querySelector("#mq-pfacts .mq-method").getBoundingClientRect();
     const zone={left:b.left,right:b.right,top:b.top-10,bottom:b.bottom+10};
     const overlaps=[...document.querySelectorAll("#modal button,#modal a[href],#modal [tabindex]")].filter(el=>!el.classList.contains("mq-method")&&el.getClientRects().length).filter(el=>{
       const r=el.getBoundingClientRect();return r.left<zone.right&&r.right>zone.left&&r.top<zone.bottom&&r.bottom>zone.top;}).map(el=>el.id||el.className);
     return {overlaps,above:document.elementFromPoint(b.left+b.width/2,b.top-6)?.closest(".mq-method")!=null};});
   assert.deepEqual(reach.overlaps,[],"no neighbour lies under the badge's hit area");
   assert.equal(reach.above,true,"the hit area is the badge's own");
   await page.evaluate(()=>{document.querySelector("#mq-pfacts .mq-method").focus();PLAYER.reasons=["client can't decode TrueHD"];marqueePlayerFacts();});
   assert.deepEqual(await page.evaluate(()=>[document.activeElement?.classList.contains("mq-method"),document.getElementById("mq-pfacts").innerText.includes("TrueHD")]),[true,true],"focus stays on the rebuilt badge");
   await page.evaluate(()=>{document.activeElement.blur();PLAYER.reasons=["client can't decode Dolby Vision Profile 7"];marqueePlayerFacts();});
   await capture(page,`player-${mode}`,{layout:"marquee",theme:"marquee",appearance:mode,rendering:"tv-player chrome (title bar only)",note:"synthetic PLAYER object, no media"});
   await page.evaluate(()=>document.getElementById("player").classList.add("idle"));
   await page.waitForTimeout(400);
   assert.equal(await page.evaluate(()=>getComputedStyle(document.getElementById("pbar")).visibility),"hidden","hides with the controls");
   await page.evaluate(()=>setLayout("classic"));
   assert.equal(await page.evaluate(()=>document.getElementById("mq-pfacts")),null,"the row leaves with Marquee");
   await page.evaluate(()=>{const p=document.getElementById("player");p.classList.add("idle");p.classList.remove("idle");document.getElementById("playTitle").textContent="Salt Road (again)";});
   await page.waitForTimeout(100);
   assert.equal(await page.evaluate(()=>document.getElementById("mq-pfacts")),null,"no observer outlives Marquee");
   await page.evaluate(()=>setLayout("marquee"));
   await page.evaluate(()=>{const p=document.getElementById("player");p.classList.add("idle");p.classList.remove("idle");});
   await page.waitForSelector("#mq-pfacts .mq-method");
   assert.equal(await page.evaluate(()=>getComputedStyle(document.getElementById("pseekfill")).backgroundColor),await page.evaluate(()=>{const probe=document.createElement("i");probe.style.background="var(--action-bg)";document.body.append(probe);const c=getComputedStyle(probe).backgroundColor;probe.remove();return c;}),"seek fill is the amber fill role");
   assertClean(errors);await page.close();
  }
 }finally{await browser.close();}
});
test("the phone sheet's scroll lock ends with the sheet: wider viewport, other layout",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors}=await fixture(browser,{viewport:{width:390,height:844},admin:true});
  await page.goto("http://marquee.test/#/");await page.waitForSelector(".mq-home [data-remote-item]");
  const scrolls=async label=>{
   await page.evaluate(()=>window.scrollTo(0,0));await page.mouse.move(200,400);await page.mouse.wheel(0,600);
   await page.waitForFunction(()=>window.scrollY>0,null,{timeout:3000}).catch(()=>{});
   assert.ok(await page.evaluate(()=>window.scrollY>0),label+": the page scrolls");
  };
  await page.locator(".mq-bottom [data-marquee-sheet]").click();
  assert.equal(await page.evaluate(()=>getComputedStyle(document.body).overflow),"hidden","the open sheet locks the page");
  await page.setViewportSize({width:844,height:900});
  await scrolls("sheet open, then 844 px");
  await page.evaluate(()=>setLayout("classic"));
  await scrolls("after switching to Classic");
  const residue=await page.evaluate(()=>({inline:document.body.style.overflow,rootClass:document.documentElement.classList.contains("mq-sheet-open"),surface:document.documentElement.dataset.marqueeSurface||null,placeholder:document.getElementById("q").placeholder,pfacts:!!document.getElementById("mq-pfacts")}));
  assert.deepEqual(residue,{inline:"",rootClass:false,surface:null,placeholder:"Search…",pfacts:false},"nothing of Marquee stays on the page");
  assertClean(errors);
 }finally{await browser.close();}
});
test("the header search placeholder returns to the previous layout's after a navigation in Marquee",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const {page,errors}=await fixture(browser,{layout:"classic",theme:"classic"});
  await page.goto("http://marquee.test/#/");await page.waitForSelector("header.top #q");
  const original=await page.evaluate(()=>document.getElementById("q").placeholder);
  await page.evaluate(()=>setLayout("marquee"));
  assert.equal(await page.evaluate(()=>document.getElementById("q").placeholder),"Search your libraries");
  await page.goto("http://marquee.test/#/library/1");await page.waitForSelector("#libbody [data-remote-item]");
  await page.evaluate(()=>setLayout("classic"));
  assert.equal(await page.evaluate(()=>document.getElementById("q").placeholder),original);
  assertClean(errors);
 }finally{await browser.close();}
});
test("TV focus is white in the player and Live TV hosts; the tab pill never runs under the controls",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const many=Array.from({length:16},(_,i)=>({id:i+1,name:i===0?"Movies":i===1?"Shows":"Library number "+(i+1),kind:i%2?"shows":"movies",item_count:4}));
  const {page,errors}=await fixture(browser,{tv:true,admin:true,viewport:{width:1920,height:1080},libs:many});
  await page.goto("http://marquee.test/#/");await page.waitForSelector(".mq-home [data-remote-item]");
  const geometry=await page.evaluate(()=>{const tabs=document.querySelector(".mq-tabs"),r=tabs.getBoundingClientRect(),ctl=document.querySelector(".mq-ctl").getBoundingClientRect(),brand=document.querySelector(".mq-top-brand").getBoundingClientRect();return {overflowing:tabs.scrollWidth>tabs.clientWidth,clearRight:r.right<=ctl.left,clearLeft:r.left>=brand.right,fits:document.documentElement.scrollWidth<=innerWidth};});
  assert.deepEqual(geometry,{overflowing:true,clearRight:true,clearLeft:true,fits:true},"the pill scrolls inside its own space");
  const searching=await page.evaluate(()=>{marqueeSearch();const form=document.getElementById("header-search").getBoundingClientRect(),tabs=document.querySelector(".mq-tabs").getBoundingClientRect(),top=document.querySelector(".mq-top").getBoundingClientRect();return {focused:document.activeElement.id,below:form.top>=tabs.bottom,inside:form.bottom<=top.bottom,centre:Math.abs((form.left+form.right)/2-innerWidth/2)<2};});
  assert.deepEqual(searching,{focused:"q",below:true,inside:true,centre:true},"TV search opens on its own row inside the bar");
  await page.keyboard.press("Tab");
  await page.evaluate(()=>{const last=Array.from(document.querySelectorAll(".mq-tabs .mq-tab")).pop();last.focus();});
  assert.equal(await page.evaluate(()=>{const tabs=document.querySelector(".mq-tabs").getBoundingClientRect(),tab=document.activeElement.getBoundingClientRect();return tab.left>=tabs.left-1&&tab.right<=tabs.right+1;}),true,"the focused tab is kept in view");
  const white=await page.evaluate(()=>{const probe=document.createElement("i");probe.style.color="var(--text)";document.body.append(probe);const c=getComputedStyle(probe).color;probe.remove();return c;});
  await page.evaluate(()=>{document.getElementById("modal").classList.add("open");const host=document.getElementById("live-tv-host");const card=document.createElement("button");card.className="lth-card prev";card.id="mq-test-card";host.append(card);});
  await page.keyboard.press("Tab");
  const modal=await page.evaluate(()=>{const b=document.querySelector("#modal button");b.focus();const s=getComputedStyle(b);return {visible:b.matches(":focus-visible"),width:s.outlineWidth,color:s.outlineColor};});
  assert.equal(modal.visible,true);assert.equal(modal.width,"4px");assert.equal(modal.color,white,"player focus is white, not amber");
  const card=await page.evaluate(()=>{const s=getComputedStyle(document.getElementById("mq-test-card"));return {width:s.outlineWidth,color:s.outlineColor};});
  assert.deepEqual(card,{width:"4px",color:white},"Live TV preview cursor is white, not amber");
  await page.evaluate(()=>{document.getElementById("mq-test-card").remove();document.getElementById("modal").classList.remove("open");setLayout("classic");});
  assert.equal(await page.evaluate(()=>document.documentElement.dataset.marqueeSurface),undefined,"the root surface leaves with Marquee");
  assertClean(errors);
 }finally{await browser.close();}
});
const liveTv=()=>{
 const now=Math.floor(Date.now()/1000),stations=["Coastline","Harbor News","Northfield 24","Public Television of the Greater Bay","Kids","Films","Sport"];
 return {channels:stations.map((name,i)=>({id:"c"+i,guide_number:String(203+i),guide_name:name,support:"ready",drm:false})),
  guide:stations.map((name,i)=>({id:"c"+i,programmes:[{title:i===1?"An evening report whose title is far too long for one narrow line":"Programme "+(i+1),start:now-600,end:now+2400},{title:"Weather at seven, with the long-range outlook",start:now+2400,end:now+6000}]}))};
};
async function miniGuide(browser,{width,height,tv,mode}){
 const run=await fixture(browser,{viewport:{width,height},tv,mode,liveTv:liveTv()}),{page}=run;
 await page.goto("http://marquee.test/#/live-tv");await page.waitForFunction(()=>typeof LIVE_TV!=="undefined"&&LIVE_TV.guide&&LIVE_TV.channels.length===7);
 // The shipped overlay painter over a selected channel; no tuner is opened.
 await page.evaluate(()=>{LIVE_TV.selected="c1";const host=liveTvHost();host.hidden=false;document.getElementById("live-tv-status").hidden=true;liveTvSetMode("full");document.getElementById("live-tv-video").addTextTrack("captions","English CC1","en");liveTvRefreshCaptionControls();liveTvReveal();liveTvPaint();});
 return run;
}
// Paint, add the technical line (a real one needs a tuner's status) and
// measure in one turn, so a repaint cannot drop the line in between.
const measureMiniGuide=page=>page.evaluate(()=>{
 liveTvPaint();document.querySelector(".lth-tech").textContent="1080i · H.264 · AAC stereo · 6.4 Mbps";
 const all=s=>Array.from(document.querySelectorAll("#live-tv-overlay "+s)),shown=e=>e.getClientRects().length>0,box=e=>e.getBoundingClientRect();
 const hit=(a,b)=>a.left<b.right-1&&b.left<a.right-1&&a.top<b.bottom-1&&b.top<a.bottom-1;
 const top=box(all(".lth-top")[0]),bottom=box(all(".lth-bottom")[0]),caption=document.querySelector(".lth-captions"),c=box(caption);
 const text=all("*").filter(e=>shown(e)&&Array.from(e.childNodes).some(n=>n.nodeType===3&&n.textContent.trim()));
 return {rows:all(".lth-card").filter(shown).map(e=>({id:e.dataset.channel,programme:box(e.querySelector("small")).width})),
  outside:all("*").filter(e=>shown(e)&&(box(e).left<-1||box(e).right>innerWidth+1)).map(e=>e.className||e.tagName),
  covered:all(".lth-acts button").some(a=>hit(box(a),box(all(".lth-now")[0]))),panels:hit(top,bottom),
  captions:shown(caption),captionHit:hit(c,top)||hit(c,bottom),smallest:Math.min(...text.map(e=>parseFloat(getComputedStyle(e).fontSize)))};
});
test("Live TV mini-guide keeps every row's programme, actions and type readable on TV, desktop and phone",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  for(const [width,height,tv,mode] of [[1920,1080,true,"dark"],[1920,1080,true,"light"],[1280,720,true,"dark"],[1440,900,false,"dark"],[1440,900,false,"light"],[1024,768,false,"dark"],[840,900,false,"dark"],[700,900,false,"dark"],[390,844,false,"dark"],[390,844,false,"light"],[320,700,false,"dark"],[844,390,false,"dark"],[667,375,false,"dark"]]){
   const where=`${tv?"TV":"web"} ${width}x${height} ${mode}`,{page,errors}=await miniGuide(browser,{width,height,tv,mode});
   for(const preview of [false,true]){
    if(preview)await page.evaluate(()=>{liveTvPreviewChannel(1);liveTvPreviewChannel(1);});
    const state=await measureMiniGuide(page),at=where+(preview?" with a preview":"");
    assert.deepEqual(state.rows.map(r=>r.id),preview?["c0","c1","c2","c3"]:["c0","c1","c2"],at+": the channel, its neighbours and any preview");
    assert.ok(state.rows.every(r=>r.programme>=120),at+": every row shows its programme "+JSON.stringify(state.rows));
    assert.deepEqual(state.outside,[],at+": nothing runs off the screen");
    assert.equal(state.covered,false,at+": actions do not cover the channel banner");
    assert.equal(state.panels,false,at+": banner and rows stay apart");
    assert.equal(state.captions,true,at+": captions are offered");assert.equal(state.captionHit,false,at+": captions sit clear of the banner and rows");
    if(tv)assert.ok(state.smallest>=24,at+": smallest text "+state.smallest);
   }
   assert.deepEqual(await page.evaluate(()=>({preview:LIVE_TV.preview,selected:LIVE_TV.selected})),{preview:"c3",selected:"c1"},where+": a preview does not tune");
   const id=`${tv?"tv-":""}${mode}-${width}x${height}`;
   await capture(page,"mini-guide-"+id,{layout:"marquee",theme:"marquee",appearance:mode,rendering:"tv-live"});
   await page.evaluate(()=>liveTvGuideSheet());
   const sheet=await page.evaluate(()=>{const e=document.getElementById("live-tv-sheet"),probe=document.createElement("i");probe.style.cssText="color:var(--text);background:var(--panel)";e.append(probe);const p=getComputedStyle(probe),s=getComputedStyle(e),want=[p.backgroundColor,p.color],got=[s.backgroundColor,getComputedStyle(e.querySelector(".section")).color];probe.remove();const sizes=Array.from(e.querySelectorAll("*")).filter(n=>n.textContent.trim()).map(n=>parseFloat(getComputedStyle(n).fontSize));return {want,got,smallest:Math.min(...sizes),solid:!/rgba|\//.test(s.backgroundColor),captions:document.querySelector(".lth-captions").getClientRects().length};});
   if(tv)assert.ok(sheet.smallest>=24,where+": smallest sheet text "+sheet.smallest);
   assert.deepEqual(sheet.got,sheet.want,where+": the sheet takes the palette");assert.equal(sheet.solid,true,where+": the sheet is solid");assert.equal(sheet.captions,0,where+": captions do not sit on the sheet");
   await capture(page,"mini-guide-sheet-"+id,{layout:"marquee",theme:"marquee",appearance:mode,rendering:"tv-live, On now sheet"});
   await page.evaluate(()=>liveTvGuideSheet());
   assert.equal(await page.evaluate(()=>document.querySelector(".lth-captions").getClientRects().length),1,where+": captions return with the picture");
   assertClean(errors);await page.close();
  }
 }finally{await browser.close();}
});
test("Live TV captions keep their place in the dock and beside Playback info on the TV surface",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  for(const [width,height] of [[1920,1080],[1280,720]]){
   const {page,errors}=await miniGuide(browser,{width,height,tv:true,mode:"dark"});
   const right=await page.evaluate(()=>{const host=liveTvHost();host.classList.add("pi-docked");const r=document.querySelector(".lth-captions").getBoundingClientRect().right,o=document.getElementById("live-tv-overlay").getBoundingClientRect().right;host.classList.remove("pi-docked");return {captions:r,overlay:o};});
   assert.ok(right.overlay<width&&right.captions<=right.overlay,width+": clear of the docked panel "+JSON.stringify(right));
   const dock=await page.evaluate(()=>{liveTvSetMode("dock");const layout=document.documentElement.dataset.layout,place=()=>{const c=document.querySelector(".lth-captions"),b=c.getBoundingClientRect(),v=document.getElementById("live-tv-video").getBoundingClientRect();return {top:b.top-v.top,right:v.right-b.right,font:getComputedStyle(c).fontSize,inside:b.bottom<=v.bottom};};const marquee=place();document.documentElement.dataset.layout="classic";const classic=place();document.documentElement.dataset.layout=layout;return {marquee,classic};});
   assert.equal(dock.marquee.inside,true,width+": captions stay on the docked picture");assert.deepEqual(dock.marquee,dock.classic,width+": the dock's selector is the shared one");
   assertClean(errors);await page.close();
  }
 }finally{await browser.close();}
});
