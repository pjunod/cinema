"use strict";
// Home's Shortcuts tiles in a real browser, against the shipping assets and an
// intercepted synthetic API (the Marquee harness's shape), in every layout.
// docs/features/HOME-LIBRARY-PLACEMENT.md §2.1 says what a tile is. Set
// HOME_SHORTCUTS_SCREENSHOTS=<dir> to keep the captures.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright"),{test}=require("node:test");
const assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path");
const root=path.resolve(__dirname,"../../crates/plurxd/src/web"),output=process.env.HOME_SHORTCUTS_SCREENSHOTS;
const colours=["#40382a","#2b3a55","#24403b","#4a2f2c","#3d2d46","#2f3f2e","#2d3948"];
const names=["Salt Road","The Quiet Orbit","Glasshouse","Ember Season","Low Winter Sun","Kite Weather","Old Harbour"];
const libs=[{id:1,name:"Movies",kind:"movies",item_count:80},{id:2,name:"Shows",kind:"shows",item_count:12},
 {id:4,name:"Home videos",kind:"homevideos",item_count:6},{id:5,name:"Not scanned yet",kind:"movies",item_count:0}];
const movie=i=>({id:i+1,library_id:1,kind:"movie",title:names[i%7],year:2026-(i%6),resolution:2160,runtime_ms:6480000,poster:`/fixture-art/poster/${i}.svg`});
const clip=i=>({id:400+i,library_id:4,kind:"video",title:"Clip "+i,runtime_ms:60000,recorded_at:"2026-07-04T12:00:00Z",backdrop:`/fixture-art/wide/${i}.svg`});
const items=Array.from({length:12},(_,i)=>movie(i));
const previews={1:items,2:items.slice(3,9).map(i=>({...i,id:i.id+100,library_id:2,kind:"show"})),4:Array.from({length:6},(_,i)=>clip(i)),5:[]};
const homeRows={
 layout:[{key:"shortcuts",kind:"shortcuts"},{key:"continue_watching",kind:"builtin"},{key:"recently_added",kind:"builtin"},{key:"library:2",kind:"library",library_id:2}],
 shortcuts:[{key:"library:1",kind:"library",library_id:1,title:"Movies",library_kind:"movies"},
  {key:"library:4",kind:"library",library_id:4,title:"Home videos",library_kind:"homevideos"},
  {key:"dest:live_tv",kind:"destination"},
  {key:"row:12",kind:"row",row_id:12,title:"Date night"},
  {key:"library:5",kind:"library",library_id:5,title:"Not scanned yet",library_kind:"movies"}],
 rows:{12:{title:"Date night",items:items.slice(5,7),total:2}}};
const poster=i=>`<svg xmlns="http://www.w3.org/2000/svg" width="400" height="600" viewBox="0 0 400 600"><rect width="400" height="600" fill="${colours[i%7]}"/><circle cx="${90+i*37%220}" cy="${170+i*53%160}" r="120" fill="#e8b04a" fill-opacity=".28"/><path d="M0 600L160 330 280 470 400 300V600Z" fill="#000" fill-opacity=".3"/></svg>`;
const wide=i=>`<svg xmlns="http://www.w3.org/2000/svg" width="960" height="540" viewBox="0 0 960 540"><rect width="960" height="540" fill="${colours[(i+2)%7]}"/><circle cx="720" cy="150" r="90" fill="#fff" fill-opacity=".3"/><path d="M0 540L300 260 520 420 760 240 960 380V540Z" fill="#000" fill-opacity=".3"/></svg>`;

async function fixture(browser,layout,viewport,touch){
 const page=await browser.newPage({viewport,hasTouch:touch,isMobile:touch,reducedMotion:"reduce"});
 const errors=[];page.on("pageerror",e=>errors.push(e.message));
 await page.addInitScript(layout=>{
  localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_layout",layout);
  localStorage.setItem("plurx_theme",layout==="marquee"?"marquee":"classic");localStorage.setItem("plurx_appearance","dark");
 },layout);
 await page.route("**/*",async route=>{
  const u=new URL(route.request().url()),p=u.pathname,key=p.replace("/api/v1","");
  if(u.hostname!=="shortcuts.test")return route.abort();
  if(p==="/"||p.startsWith("/assets/")){
   const file=path.join(root,p==="/"?"index.html":p.slice(8));if(!fs.existsSync(file))return route.fulfill({status:404,body:""});
   const type=p==="/"?"text/html":p.endsWith(".css")?"text/css":p.endsWith(".png")?"image/png":"text/javascript";
   return route.fulfill({contentType:type,body:fs.readFileSync(file)});
  }
  if(p.startsWith("/fixture-art/")){const i=Number(p.split("/").pop().split(".")[0])||0;return route.fulfill({contentType:"image/svg+xml",body:p.includes("/wide/")?wide(i):poster(i)});}
  let data={};
  if(key==="/server")data={name:"Cinema",version:"Shortcuts synthetic preview",setup_required:false,cluster_enabled:false};
  else if(key==="/me")data={id:1,username:"Viewer",is_admin:false};
  else if(key==="/features")data={live_tv:true,recordings:true,library_channels:true,shared_libraries:false};
  else if(key==="/libraries")data=libs;
  else if(key==="/hubs")data={continue_watching:items.slice(0,4),next_up:[],recently_added:items.slice(4,12)};
  else if(key==="/home/rows")data=homeRows;
  else if(key==="/home/previews")data={libraries:libs.map(l=>({library:l,items:previews[l.id],total:previews[l.id].length}))};
  else if(key==="/coming-soon")data={configured:false,entries:[]};
  else if(key==="/dvr/reminders/due")data=[];
  else if(key.startsWith("/lists/"))data={items:[]};
  return route.fulfill({contentType:"application/json",body:JSON.stringify(data)});
 });
 await page.goto("http://shortcuts.test/#/");
 await page.waitForSelector(".shortcut-tile");
 await page.waitForFunction(()=>[...document.querySelectorAll(".shortcut-art img")].every(i=>i.complete&&i.naturalWidth>0));
 return {page,errors};
}
const measure=page=>page.evaluate(()=>{
 const box=el=>{const r=el.getBoundingClientRect();return {left:r.left,right:r.right,top:r.top,bottom:r.bottom,width:r.width,height:r.height};};
 const posterCard=document.querySelector(".rowscroll:not([data-shelf-kind=shortcuts]) .poster");
 return {
  poster:posterCard?box(posterCard):null,
  fits:document.documentElement.scrollWidth<=innerWidth,
  tiles:[...document.querySelectorAll(".shortcut-tile")].map(tile=>{
   const label=tile.querySelector(".shortcut-label"),icon=tile.querySelector(".shortcut-icon");
   return {...box(tile),href:tile.getAttribute("href"),name:label.querySelector("strong").textContent,line:label.querySelector("span")?.textContent||"",
    plain:tile.classList.contains("shortcut-plain"),label:box(label),icon:icon?box(icon):null,
    art:[...tile.querySelectorAll(".shortcut-art>*")].map(box),hidden:tile.querySelector(".shortcut-art")?.getAttribute("aria-hidden")};
  })};
});

for(const layout of ["classic","catalog","meridian","theater","marquee"]){
 for(const [form,viewport,touch] of [["desktop",{width:1440,height:1000},false],["phone",{width:390,height:844},true]]){
  test(`${layout} ${form}: Shortcuts tiles are pictures of what they open`,async()=>{
   const browser=await chromium.launch({headless:true});
   try{
    const {page,errors}=await fixture(browser,layout,viewport,touch);
    const m=await measure(page);
    if(output){fs.mkdirSync(output,{recursive:true});await page.locator(".shortcut-tile").first().scrollIntoViewIfNeeded();await page.screenshot({path:path.join(output,`${layout}-${form}.png`)});}
    assert.deepEqual(errors,[],"shipping app has no script errors");
    assert.ok(m.fits,"Home does not scroll sideways");
    assert.deepEqual(m.tiles.map(t=>[t.name,t.line,t.href,t.art.length]),[
     ["Movies","On this server","#/library/1",3],
     ["Home videos","On this server","#/library/4",1],
     ["Live TV","","#/live-tv",0],
     ["Date night","2 titles","#/row/12",2],
     ["Not scanned yet","On this server","#/library/5",0]]);
    const first=m.tiles[0];
    for(const [i,tile] of m.tiles.entries()){
     assert.ok(Math.abs(tile.width/tile.height-16/9)<0.02,`${tile.name} is 16:9 (${tile.width}x${tile.height})`);
     assert.ok(Math.abs(tile.width-first.width)<1&&Math.abs(tile.height-first.height)<1,`${tile.name} is the size of every other tile`);
     assert.ok(tile.width>=220,`${tile.name} is a card, not a chip (${tile.width})`);
     if(i) assert.ok(tile.left>=m.tiles[i-1].right+8,`${tile.name} stands clear of the tile before it`);
     assert.ok(tile.label.left>=tile.left&&tile.label.right<=tile.right+0.5&&tile.label.bottom<=tile.bottom+0.5&&tile.label.top>=tile.top,`${tile.name}'s label is inside it`);
     assert.equal(tile.plain,!tile.art.length);
     if(tile.art.length){
      assert.equal(tile.hidden,"true","artwork is decoration");
      const widths=tile.art.map(a=>a.width);
      assert.ok(Math.max(...widths)-Math.min(...widths)<1.5,`${tile.name}'s pictures are equal columns`);
      for(const a of tile.art) assert.ok(a.height>=tile.height-3&&a.left>=tile.left-0.5&&a.right<=tile.right+0.5,`${tile.name}'s pictures fill it`);
     }else{
      assert.ok(tile.icon&&tile.icon.width>=40&&tile.icon.bottom<=tile.label.top+1,`${tile.name} shows its icon above its label`);
     }
    }
    if(m.poster) assert.ok(first.width>=m.poster.width*1.5,"a tile is wider than a poster");
   }finally{await browser.close();}
  });
 }
}
