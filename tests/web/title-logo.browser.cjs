"use strict";
// A title's artwork logo on the shipped item page, in every layout: it takes
// the name's place only once loaded and only where it can be read, and nothing
// moves when it does. Set TITLE_LOGO_SCREENSHOTS=<dir> to keep the pages.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright"),{test}=require("node:test");
const assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path");
const root=path.resolve(__dirname,"../../crates/plurxd/src/web"),output=process.env.TITLE_LOGO_SCREENSHOTS;
const overview="A cartographer returns to the estuary she left at nineteen.";
const svg=body=>`<svg xmlns="http://www.w3.org/2000/svg" ${body}</svg>`;
const wordmark=ink=>svg(`width="560" height="180"><text x="6" y="130" font-family="Georgia,serif" font-size="104" font-weight="700" fill="${ink}">Salt Road</text>`);
const art=svg('width="1600" height="900"><rect width="1600" height="900" fill="#2b3a55"/><circle cx="1250" cy="260" r="190" fill="#e8b04a"/>');

async function open(browser,{layout="classic",theme="noirr",mode="dark",logo="white",admin=false,viewport={width:1440,height:900},forced=false,hold=null,home=false,lists=null,title="Salt Road"}={}){
  const page=await browser.newPage({viewport,reducedMotion:"reduce",...(forced?{forcedColors:"active"}:{})});
  page.problems=[];page.on("pageerror",error=>page.problems.push(error.message));
  await page.addInitScript(({layout,theme,mode})=>{
    localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_layout",layout);
    localStorage.setItem("plurx_theme",theme);localStorage.setItem("plurx_appearance",mode);
  },{layout,theme,mode});
  const item={id:1,library_id:1,kind:"movie",title,year:2026,runtime_ms:6480000,overview,
    poster:"/api/v1/images/1-poster.jpg",backdrop:"/api/v1/images/1-backdrop.jpg",...(logo?{logo:`/api/v1/images/1-logo-${logo}.png?v=2`}:{})};
  const files=[{id:101,filename:"Salt Road (2026).mkv",available:true,duration_ms:6480000,video_codec:"hevc",width:3840,height:2160,audio_streams:[],subtitle_streams:[]}];
  await page.route("**/*",async route=>{
    const url=new URL(route.request().url()),p=url.pathname,key=p.replace("/api/v1","");
    if(url.hostname!=="title-logo.test") return route.abort();
    if(p==="/"||p.startsWith("/assets/")){
      const file=path.join(root,p==="/"?"index.html":p.slice(8));
      if(!fs.existsSync(file)) return route.fulfill({status:404,body:""});
      return route.fulfill({contentType:p==="/"?"text/html":p.endsWith(".css")?"text/css":"text/javascript",body:fs.readFileSync(file)});
    }
    if(key.startsWith("/images/1-logo-")){
      if(hold) await hold;
      if(key.includes("broken")) return route.fulfill({status:404,body:"missing"});
      return route.fulfill({contentType:"image/svg+xml",body:wordmark(key.includes("black")?"#000":"#fff")});
    }
    if(key.startsWith("/images/")) return route.fulfill({contentType:"image/svg+xml",body:art});
    let data={};
    if(key==="/server") data={name:"Cinema",setup_required:false};
    else if(key==="/me") data={id:1,username:"Viewer",is_admin:admin};
    else if(key==="/libraries") data=[{id:1,name:"Movies",kind:"movies",item_count:1}];
    else if(key==="/items/1") data={item,files,ancestors:[],children:[]};
    else if(key==="/hubs") data={continue_watching:[{...item,watch:{position_ms:840000,duration_ms:6480000,watched:false}}],next_up:[],recently_added:[]};
    else if(lists&&key.startsWith("/lists/")){ await lists; data={items:[{...item,id:2,title:"Listed",logo:undefined}]}; }
    else if(lists&&key==="/home/rows"){ await lists; data={layout:[{key:"watchlist"},{key:"continue_watching"}],rows:{}}; }
    else if(key==="/home/previews") data={libraries:[]};
    else if(key==="/dvr/reminders/due") data=[];
    return route.fulfill({contentType:"application/json",body:JSON.stringify(data)});
  });
  await page.goto(`http://title-logo.test/#/${home?"":"item/1"}`,{waitUntil:"domcontentloaded"});
  await page.waitForSelector(home?"#main .th-title":"#main h1");
  return page;
}
// What is painted: the logo, or the name. The name is in the page either way.
const painted=page=>page.evaluate(()=>{
  const h1=document.querySelector("#main h1.th-title")||document.querySelector("#main h1"),text=h1.querySelector(".titlelogo-text"),img=h1.querySelector(".titlelogo-img");
  const visible=element=>!!element&&getComputedStyle(element).display!=="none"&&Number(getComputedStyle(element).opacity)>0;
  return {name:text?visible(text):true,logo:visible(img),heading:h1.textContent.trim()};
});
const settled=page=>page.waitForFunction(()=>{const img=document.querySelector(".titlelogo-img");return !img||(img.complete&&TITLE_LOGO_INKS.has(img));});
const keep=(page,name)=>output?page.screenshot({path:path.join(output,`${name}.png`)}):null;

let browser;
test.before(async()=>{browser=await chromium.launch({headless:true});});
test.after(()=>browser?.close());

for(const layout of ["classic","catalog","theater","meridian","marquee"]){
  test(`${layout} shows the logo and nothing moves when it lands`,async()=>{
    let release;const page=await open(browser,{layout,admin:true,theme:["meridian","marquee"].includes(layout)?layout:"noirr",hold:new Promise(resolve=>{release=resolve;})});
    // The tags arrive on their own request and push the buttons down.
    await page.waitForSelector("#item-tags");await page.evaluate(()=>document.fonts.ready);
    const before=await painted(page);
    assert.deepEqual([before.name,before.logo],[true,false],"the name shows while the logo loads");
    const place=()=>page.evaluate(()=>[...document.querySelectorAll("#main p.overview,#main .btnplay,#main .manage summary")].map(e=>{const r=e.getBoundingClientRect();return [r.x,r.y,r.width,r.height];}));
    const places=await place();
    assert.ok(places.length>=3,"the overview, Play and Manage are on the page");
    release();await settled(page);
    const after=await painted(page);
    assert.deepEqual([after.name,after.logo],[false,true]);
    assert.match(after.heading,/^Salt Road/,"a screen reader still hears the name");
    assert.deepEqual(await place(),places);
    const clear=await page.evaluate(()=>{
      const logo=document.querySelector(".titlelogo-img").getBoundingClientRect(),head=document.querySelector("#main .dhead,#main .th-fg").getBoundingClientRect();
      const manage=document.querySelector("#main .manage summary").getBoundingClientRect();
      return logo.right<=head.right+1&&(manage.bottom<=logo.top+1||manage.top>=logo.bottom-1||manage.left>=logo.right-1);
    });
    assert.equal(clear,true,"the logo fits its column and does not cover Manage");
    assert.deepEqual(page.problems,[]);
    await keep(page,layout);await page.close();
  });
}

// The title that fronts Home wears the logo its own page does.
for(const [layout,viewport] of [["theater",{width:1440,height:900}],["theater",{width:390,height:844}],["meridian",{width:1440,height:900}]]){
  test(`the ${layout} Home hero shows the logo at ${viewport.width} px and nothing moves`,async()=>{
    let release;const page=await open(browser,{home:true,layout,viewport,theme:layout==="meridian"?layout:"noirr",hold:new Promise(resolve=>{release=resolve;})});
    await page.evaluate(()=>document.fonts.ready);
    const before=await painted(page);
    assert.deepEqual([before.name,before.logo],[true,false],"the name shows while the logo loads");
    const place=()=>page.evaluate(()=>[...document.querySelectorAll("#main .th-meta,#main .th-desc,#main .th-fg .btnplay")].map(e=>{const r=e.getBoundingClientRect();return [r.x,r.y,r.width,r.height];}));
    const places=await place();
    assert.equal(places.length,3);
    release();await settled(page);
    const after=await painted(page);
    assert.deepEqual([after.name,after.logo,after.heading],[false,true,"Salt Road"]);
    assert.deepEqual(await place(),places);
    const clear=await page.evaluate(()=>{
      const box=s=>document.querySelector(s).getBoundingClientRect(),logo=box(".titlelogo-img"),column=box("#main .th-fg");
      return logo.left>=column.left-1&&logo.right<=column.right+1&&logo.bottom<=box("#main .th-meta").top+1&&logo.top>=box("#main .th-kick").bottom-1;
    });
    assert.equal(clear,true,"the logo fits its column and covers nothing");
    assert.deepEqual(page.problems,[]);
    await keep(page,`home-${layout}-${viewport.width}`);await page.close();
  });
}

test("a later part of Home arriving does not blink the logo",async()=>{
  let release;const page=await open(browser,{home:true,layout:"theater",lists:new Promise(resolve=>{release=resolve;})});
  await settled(page);
  assert.equal((await painted(page)).logo,true);
  // Every state the hero's title is put in, from the moment it is inserted.
  await page.evaluate(()=>{
    window.blinks=0;
    new MutationObserver(()=>{ if(!document.querySelector("#main .th-title .titlelogo.has-logo")) window.blinks++; })
      .observe(document.getElementById("main"),{childList:true,subtree:true});
  });
  release();
  await page.waitForFunction(()=>document.querySelector("#main").innerHTML.includes("Listed"));
  assert.equal(await page.evaluate(()=>window.blinks),0);
  assert.equal((await painted(page)).logo,true);
  assert.deepEqual(page.problems,[]);
  await page.close();
});

test("the Home hero keeps the name without a usable logo, three lines at most",async()=>{
  const long="The Long and Winding Account of the Salt Road and Everyone Who Ever Walked It ".repeat(4).trim();
  const heights=[];
  for(const [name,options] of [["none",{logo:null}],["black",{logo:"black"}]]){
    const page=await open(browser,{home:true,layout:"theater",title:long,...options});
    await settled(page);
    const now=await painted(page);
    assert.deepEqual([now.name,now.logo],[true,false],name);
    heights.push(await page.evaluate(()=>document.querySelector("#main .th-title").getBoundingClientRect().height));
    await keep(page,`home-long-${name}`);await page.close();
  }
  assert.ok(Math.abs(heights[0]-heights[1])<2,`clamped alike: ${heights}`);
});

test("the name stays when the logo cannot be used",async()=>{
  await Promise.all([
    ["none",{logo:null}],["broken",{logo:"broken"}],["black-on-dark",{logo:"black"}],
    ["white-on-light",{mode:"light"}],["forced-colours",{forced:true}],
  ].map(async([name,options])=>{
    const page=await open(browser,options);
    if(name==="broken") await page.waitForFunction(()=>!document.querySelector(".titlelogo-img")); else await settled(page);
    const now=await painted(page);
    assert.deepEqual([now.name,now.logo],[true,false],name);
    await keep(page,name);await page.close();
  }));
});

test("changing the theme with the page open decides again",async()=>{
  const page=await open(browser,{logo:"black"});
  await settled(page);
  assert.equal((await painted(page)).logo,false);
  await page.evaluate(()=>setAppearance("light"));
  await page.waitForFunction(()=>document.querySelector(".titlelogo.has-logo"));
  await keep(page,"black-on-light");
  await page.evaluate(()=>setAppearance("dark"));
  await page.waitForFunction(()=>!document.querySelector(".titlelogo.has-logo"));
  await page.close();
});

test("a phone, a television and the terminal theme show it whole",async()=>{
  await Promise.all([
    ["phone",{viewport:{width:390,height:844}}],["phone-theater",{layout:"theater",viewport:{width:390,height:844}}],
    ["television",{layout:"marquee",theme:"marquee",viewport:{width:1920,height:1080}}],["terminal",{theme:"terminal"}],
  ].map(async([name,options])=>{
    const page=await open(browser,options);
    await settled(page);
    assert.equal((await painted(page)).logo,true,name);
    const fits=await page.evaluate(()=>{const r=document.querySelector(".titlelogo-img").getBoundingClientRect();return r.left>=0&&r.right<=innerWidth;});
    assert.equal(fits,true,name);
    await keep(page,name);await page.close();
  }));
});
