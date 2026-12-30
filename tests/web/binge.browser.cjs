"use strict";
// Binge screens in the shipped shell, at desktop and phone widths, in every
// layout: the strip paints, each dialog opens inside the viewport with focus
// in it and gives focus back to its trigger, a poll leaves scrollY and the
// focused element alone, and the Up next card sits inside the visible player.
// Geometry is checked with bounding boxes, not visibility alone.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright");
const {test}=require("node:test"),assert=require("node:assert/strict");
const fs=require("node:fs"),path=require("node:path");
const root=path.resolve(__dirname,"../../crates/plurxd/src/web");
const contracts=path.resolve(__dirname,"../contracts/binge");
const fixture=name=>JSON.parse(fs.readFileSync(path.join(contracts,`${name}.json`),"utf8"));

const show={id:100,kind:"show",title:"Severance",library_id:1,tmdb_id:95396,overview:"Work and life, split.",rollup:{leaves:20,watched:6}};
const seasons=[1,2].map(n=>({id:200+n,kind:"season",title:`Season ${n}`,season_number:n,parent_id:100,rollup:{leaves:10,watched:n===1?6:0}}));
const episodes=n=>Array.from({length:10},(_,i)=>({id:1000+n*100+i+1,kind:"episode",title:`Episode ${i+1}`,season_number:n,episode_number:i+1,
  watch:n===1&&i<6?{watched:true}:null,runtime_ms:3000000}));

function fixtureRoutes(state){
 return async route=>{
  const url=new URL(route.request().url()),p=url.pathname,method=route.request().method();
  if(url.hostname!=="cinema.test")return route.abort();
  if(p==="/"||p.startsWith("/assets/")){
   const file=path.join(root,p==="/"?"index.html":p.slice(8));
   return fs.existsSync(file)?route.fulfill({contentType:p==="/"?"text/html":p.endsWith(".css")?"text/css":"text/javascript",body:fs.readFileSync(file)}):route.fulfill({status:404,body:""});
  }
  const key=p.replace("/api/v1","");let data={};
  if(key==="/server")data={name:"Cinema",setup_required:false};
  else if(key==="/me")data={id:2,username:"mia",is_admin:false};
  else if(key==="/features")data={movies:true,tv:true};
  else if(key==="/libraries")data=[{id:1,name:"Shows",kind:"shows"}];
  else if(key==="/dvr/reminders/due"||key==="/delegation/clients")data=[];
  else if(key==="/items/100")data={item:show,files:[],children:seasons,ancestors:[]};
  else if(key==="/items/101"||key==="/items/102")data={item:{...show,id:Number(key.slice(-3)),title:key.endsWith("1")?"Pluribus":"Slow Horses"},files:[],children:[],ancestors:[]};
  else if(key==="/items/201"||key==="/items/202"){const n=Number(key.slice(-1));data={item:seasons[n-1],files:[],children:episodes(n),ancestors:[show]};}
  else if(/^\/items\/\d+\/annotations$/.test(key))data={ratings:[],watchlist:false,favorite:false};
  else if(/^\/items\/\d+\/tags$/.test(key)||key==="/tags")data={tags:[]};
  else if(key==="/binge/shows/100"){state.reads++;data=state.status;}
  else if(key==="/binge/people")data=fixture("people");
  else if(key==="/binge")data=fixture("overview");
  else if(key.startsWith("/binge/")&&method!=="GET"){state.writes.push(`${method} ${key}`);data={started:true,invitations:0};}
  else if(key==="/hubs")data={continue_watching:[],next_up:[],recently_added:[]};
  else if(key==="/home/previews")data={libraries:[]};
  else if(key==="/home/rows")data={layout:[{key:"continue_watching"},{key:"binging"},{key:"libraries"}],rows:{}};
  else if(key==="/coming-soon")data={configured:false,entries:[]};
  else if(key.startsWith("/lists/"))data={items:[]};
  return route.fulfill({contentType:"application/json",body:JSON.stringify(data)});
 };
}
// The element is on screen: inside the viewport on every edge.
async function onScreen(locator,viewport,label){
 const box=await locator.boundingBox();
 assert.ok(box,`${label}: no box`);
 assert.ok(box.x>=0&&box.y>=0&&box.x+box.width<=viewport.width+0.5&&box.y+box.height<=viewport.height+0.5,
  `${label}: ${JSON.stringify(box)} outside ${viewport.width}x${viewport.height}`);
}

const VIEWPORTS=[{width:1280,height:800},{width:375,height:740}];
const LAYOUTS=["classic","catalog","theater","meridian","marquee"];

test("binge strip and dialogs keep work on screen and focus where it belongs",async()=>{
 const browser=await chromium.launch({headless:true,...(process.env.PW_CHROMIUM_PATH?{executablePath:process.env.PW_CHROMIUM_PATH}:{})});
 try{
  for(const layout of LAYOUTS)for(const viewport of VIEWPORTS){
   const label=`${layout} ${viewport.width}px`;
   const state={status:fixture("show-none"),reads:0,writes:[]};
   const page=await browser.newPage({viewport}),errors=[];
   page.on("pageerror",e=>errors.push(e.message));
   await page.addInitScript(layout=>{localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_layout",layout);},layout);
   await page.route("**/*",fixtureRoutes(state));
   await page.goto("http://cinema.test/#/item/100");
   const start=page.locator('#binge-strip [data-binge-action="start"]');
   await start.waitFor();
   // The first paint of an uncached strip fills a slot that had no box; the
   // page must not jump by the strip's height.
   assert.equal(await page.evaluate(()=>window.scrollY),0,`${label}: the first paint does not scroll the page`);
   await start.scrollIntoViewIfNeeded();
   // Start dialog: inside the viewport, focus in it, Escape gives focus back.
   await start.click();
   const dialog=page.locator("dialog#binge-start");
   await dialog.waitFor();
   await page.waitForFunction(()=>document.querySelectorAll("#binge-people input").length===2);
   await onScreen(dialog,viewport,`${label} start dialog`);
   await onScreen(dialog.locator("[data-binge-primary]"),viewport,`${label} start primary action`);
   await onScreen(dialog.locator(".binge-consent"),viewport,`${label} start consent line`);
   assert.equal(await page.evaluate(()=>document.querySelector("dialog#binge-start").contains(document.activeElement)),true,`${label}: focus moved into the dialog`);
   assert.equal(await page.evaluate(()=>{const d=document.querySelector("dialog#binge-start");return d.scrollWidth<=d.clientWidth+1;}),true,`${label}: no horizontal scroll`);
   for(const name of await page.$$eval("#binge-people .binge-person span",spans=>spans.map(s=>{const r=s.getBoundingClientRect();return {text:s.textContent,oneLine:r.height<30,wide:r.width>=s.scrollWidth-1};})))
    assert.ok(name.oneLine&&name.wide,`${label}: invitee "${name.text}" is drawn whole on one line`);
   assert.equal(await page.evaluate(()=>document.querySelector("#binge-start-season").value),"1","default: the next unwatched episode's season");
   await page.waitForFunction(()=>document.querySelector("#binge-start-episode").value==="7");
   await page.keyboard.press("Escape");
   await dialog.waitFor({state:"detached"});
   assert.equal(await page.evaluate(()=>document.activeElement&&document.activeElement.dataset.bingeAction),"start",`${label}: focus returned to the trigger`);
   // Submit: the dialog closes and the strip shows the pending line.
   await start.click();
   await page.waitForFunction(()=>document.querySelectorAll("#binge-people input").length===2);
   state.status=fixture("show-starting");
   await dialog.locator("[data-binge-primary]").click();
   await dialog.waitFor({state:"detached"});
   await page.locator('#binge-strip [data-binge-action="withdraw"]').waitFor();
   assert.deepEqual(state.writes,["POST /binge/shows/100/start"]);
   assert.equal(await page.evaluate(()=>document.querySelector("#binge-strip").contains(document.activeElement)),true,`${label}: focus moved to the strip's new action, not lost`);
   await onScreen(page.locator("#binge-strip .binge-pending"),viewport,`${label} pending line`);
   // A member: Leave opens a confirmation focused on Stay.
   state.status=fixture("show-member-active");
   await page.evaluate(()=>bingeReread());
   const leave=page.locator('#binge-strip [data-binge-action="leave"]');
   await leave.waitFor();
   await leave.click();
   const confirm=page.locator("dialog#binge-confirm");
   await confirm.waitFor();
   await onScreen(confirm,viewport,`${label} leave confirmation`);
   assert.equal(await page.evaluate(()=>document.activeElement&&document.activeElement.hasAttribute("data-binge-safe")),true,`${label}: Stay has focus`);
   await page.keyboard.press("Enter");
   await confirm.waitFor({state:"detached"});
   assert.equal(await page.evaluate(()=>document.activeElement&&document.activeElement.dataset.bingeAction),"leave",`${label}: focus back on Leave`);
   // A poll that changes a line keeps scroll and the focused element.
   await page.evaluate(()=>{window.scrollTo(0,40);const b=document.querySelector('#binge-strip [data-binge-action="leave"]');b.focus({preventScroll:true});b.__mark=1;});
   const before=await page.evaluate(()=>window.scrollY);
   const changed=fixture("show-member-active");changed.lookahead=4;state.status=changed;
   const reads=state.reads;
   await page.evaluate(async()=>{const c=BINGE.current.ctx;bingePaint(c,await bingeShow(c.showId,{force:true}));});
   assert.equal(state.reads,reads+1);
   await page.waitForFunction(()=>/keeping 4 episodes ready/.test(document.querySelector("#binge-strip").textContent));
   assert.equal(await page.evaluate(()=>window.scrollY),before,`${label}: a poll does not scroll`);
   assert.equal(await page.evaluate(()=>document.activeElement&&document.activeElement.__mark),1,`${label}: a poll keeps the focused element`);
   // A strip wholly above the view that grows keeps what is on screen still.
   const tall=await page.evaluate(()=>document.documentElement.scrollHeight-window.innerHeight);
   if(tall>0){
    await page.evaluate(()=>{const s=document.querySelector("#binge-strip");window.scrollTo(0,s.getBoundingClientRect().bottom+window.scrollY+20);});
    const anchorBefore=await page.evaluate(()=>{const s=document.querySelector("#binge-strip");if(s.getBoundingClientRect().bottom>0)return null;
     const el=[...document.querySelectorAll("#main *")].find(e=>{const r=e.getBoundingClientRect();return r.top>=0&&r.height>0&&!s.contains(e);});el.__anchor=1;return el.getBoundingClientRect().top;});
    if(anchorBefore!==null){
     state.status=fixture("show-member-paused");   // a different line count above the view
     await page.evaluate(async()=>{const c=BINGE.current.ctx;bingePaint(c,await bingeShow(c.showId,{force:true}));});
     const anchorAfter=await page.evaluate(()=>[...document.querySelectorAll("#main *")].find(e=>e.__anchor).getBoundingClientRect().top);
     assert.ok(Math.abs(anchorAfter-anchorBefore)<=1,`${label}: content on screen stayed put (${anchorBefore} -> ${anchorAfter})`);
    }
   }
   // The season page carries the episode badges.
   await page.goto("http://cinema.test/#/item/201");
   await page.waitForFunction(()=>/Downloading 62%/.test(document.body.textContent));
   assert.deepEqual(errors,[],`${label}: no page errors`);
   await page.close();
  }
 }finally{await browser.close();}
});

test("the Up next card sits inside the player and takes focus",async()=>{
 const browser=await chromium.launch({headless:true,...(process.env.PW_CHROMIUM_PATH?{executablePath:process.env.PW_CHROMIUM_PATH}:{})});
 try{
  for(const viewport of VIEWPORTS){
   const state={status:fixture("show-member-active"),reads:0,writes:[]};
   const page=await browser.newPage({viewport}),errors=[];
   page.on("pageerror",e=>errors.push(e.message));
   await page.addInitScript(()=>{localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_autonext","1");});
   await page.route("**/*",fixtureRoutes(state));
   await page.goto("http://cinema.test/#/item/100");
   await page.locator("#binge-strip").waitFor();
   await page.evaluate(()=>{
    document.getElementById("modal").classList.add("open");
    const next={id:"1108",item:{id:1108,kind:"episode",title:"Episode 8",season_number:1,episode_number:8},playable:null,ancestors:[{id:100,kind:"show"},{id:201,kind:"season"}]};
    openUpNext(next,()=>true);
   });
   const card=page.locator("#upnext");
   await card.waitFor();
   await page.waitForFunction(()=>/Almost ready · 62%/.test(document.querySelector("#upnext").textContent));
   await onScreen(card,viewport,`up next ${viewport.width}px`);
   assert.equal(await page.evaluate(()=>document.querySelector("#upnext").contains(document.activeElement)),true,"focus moved into the card");
   await page.keyboard.press("Escape");
   await card.waitFor({state:"detached"});
   assert.deepEqual(errors,[]);
   await page.close();
  }
 }finally{await browser.close();}
});

test("a Home re-read keeps the Binging rail's scroll arrows",async()=>{
 const browser=await chromium.launch({headless:true,...(process.env.PW_CHROMIUM_PATH?{executablePath:process.env.PW_CHROMIUM_PATH}:{})});
 try{
  const state={status:fixture("show-member-active"),reads:0,writes:[]};
  const page=await browser.newPage({viewport:{width:375,height:740}}),errors=[];
  page.on("pageerror",e=>errors.push(e.message));
  await page.addInitScript(()=>{localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_layout","classic");});
  await page.route("**/*",fixtureRoutes(state));
  await page.goto("http://cinema.test/#/");
  const box=page.locator('[data-home-slot="binging"] .railbox');
  await box.waitFor();
  await page.waitForFunction(()=>document.querySelector('[data-home-slot="binging"] .railbox').classList.contains("can-r"));
  await page.evaluate(()=>bingeHomeRefresh());
  assert.equal(await box.evaluate(el=>el.classList.contains("can-r")),true,"the right arrow survives the morph");
  assert.deepEqual(errors,[]);
  await page.close();
 }finally{await browser.close();}
});

test("in a small player the Up next card's actions stay inside the player and on screen",async()=>{
 const browser=await chromium.launch({headless:true,...(process.env.PW_CHROMIUM_PATH?{executablePath:process.env.PW_CHROMIUM_PATH}:{})});
 try{
  for(const [viewport,size] of [[{width:375,height:740},{top:120,width:375,height:211}],[{width:1280,height:800},{top:140,width:800,height:450}]]){
   const state={status:fixture("show-member-active"),reads:0,writes:[]};
   const page=await browser.newPage({viewport}),errors=[];
   page.on("pageerror",e=>errors.push(e.message));
   await page.addInitScript(()=>{localStorage.setItem("plurx_token","fixture");});
   await page.route("**/*",fixtureRoutes(state));
   await page.goto("http://cinema.test/#/item/100");
   await page.locator("#binge-strip").waitFor();
   // The watch-and-browse player tracks its page slot with an inline box.
   await page.evaluate(size=>{
    document.getElementById("modal").classList.add("open");
    const player=document.getElementById("player");
    Object.assign(player.style,{position:"fixed",left:"0px",top:size.top+"px",width:size.width+"px",height:size.height+"px",inset:"auto",right:"auto",bottom:"auto"});
    player.style.top=size.top+"px";player.style.left="0px";
    const next={id:"1108",item:{id:1108,kind:"episode",title:"Episode 8",season_number:1,episode_number:8},playable:null,ancestors:[{id:100,kind:"show"},{id:201,kind:"season"}]};
    openUpNext(next,()=>true);
   },size);
   await page.locator("#upnext").waitFor();
   await page.waitForFunction(()=>/Almost ready/.test(document.querySelector("#upnext").textContent));
   const geometry=await page.evaluate(()=>{
    const p=document.getElementById("player").getBoundingClientRect();
    const c=document.getElementById("upnext").getBoundingClientRect();
    return {player:{top:p.top,bottom:p.bottom,left:p.left,right:p.right},card:{top:c.top,bottom:c.bottom},buttons:[...document.querySelectorAll("#upnext .upnext-actions button")].map(b=>{const r=b.getBoundingClientRect();return {top:r.top,bottom:r.bottom,left:r.left,right:r.right,text:b.textContent};})};
   });
   assert.ok(geometry.buttons.length>0);
   for(const b of geometry.buttons){
    const label=`${viewport.width}px player ${size.width}x${size.height}: ${b.text}`;
    assert.ok(b.top>=geometry.player.top-0.5&&b.bottom<=geometry.player.bottom+0.5&&b.left>=geometry.player.left-0.5&&b.right<=geometry.player.right+0.5,`${label} inside the player ${JSON.stringify(b)} ${JSON.stringify(geometry.player)}`);
    assert.ok(b.top>=0&&b.bottom<=viewport.height&&b.left>=0&&b.right<=viewport.width,`${label} on screen`);
    // Inside the card's visible box: a button scrolled out of the card's
    // overflow still has a box inside the player, but nobody can see it.
    assert.ok(b.top>=geometry.card.top-0.5&&b.bottom<=geometry.card.bottom+0.5,`${label} visible in the card ${JSON.stringify(b)} ${JSON.stringify(geometry.card)}`);
   }
   assert.deepEqual(errors,[]);
   await page.close();
  }
 }finally{await browser.close();}
});
