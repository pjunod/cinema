"use strict";
// The shipped item page's action row and synopsis, in a real browser: the
// Manage menu is the row's last control and its menu stays on the page, and a
// synopsis a layout clamped opens in place. Set ITEM_ACTIONS_SCREENSHOTS=<dir>
// to keep the pages.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright"),{test}=require("node:test");
const assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path");
const root=path.resolve(__dirname,"../../crates/plurxd/src/web"),output=process.env.ITEM_ACTIONS_SCREENSHOTS;
const LONG="A cartographer returns to the estuary she left at nineteen, hired to redraw a coast the sea has been quietly taking back. ".repeat(6).trim();
const art='<svg xmlns="http://www.w3.org/2000/svg" width="1600" height="900"><rect width="1600" height="900" fill="#2b3a55"/></svg>';

async function open(browser,{layout="theater",theme="noirr",overview=LONG,admin=true,viewport={width:1440,height:900},lists=null}={}){
  const page=await browser.newPage({viewport,reducedMotion:"reduce"});
  page.problems=[];page.on("pageerror",error=>page.problems.push(error.message));
  await page.addInitScript(({layout,theme})=>{
    localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_layout",layout);
    localStorage.setItem("plurx_theme",theme);localStorage.setItem("plurx_appearance","dark");
  },{layout,theme});
  const item={id:1,library_id:1,kind:"movie",title:"Salt Road",year:2026,runtime_ms:6480000,overview,
    poster:"/api/v1/images/1-poster.jpg",backdrop:"/api/v1/images/1-backdrop.jpg",watch:{position_ms:840000,duration_ms:6480000,watched:false}};
  const files=[{id:101,filename:"Salt Road (2026).mkv",available:true,duration_ms:6480000,video_codec:"hevc",width:3840,height:2160,audio_streams:[],subtitle_streams:[]}];
  await page.route("**/*",async route=>{
    const url=new URL(route.request().url()),p=url.pathname,key=p.replace("/api/v1","");
    if(url.hostname!=="item-actions.test") return route.abort();
    if(p==="/"||p.startsWith("/assets/")){
      const file=path.join(root,p==="/"?"index.html":p.slice(8));
      if(!fs.existsSync(file)) return route.fulfill({status:404,body:""});
      return route.fulfill({contentType:p==="/"?"text/html":p.endsWith(".css")?"text/css":"text/javascript",body:fs.readFileSync(file)});
    }
    if(key.startsWith("/images/")) return route.fulfill({contentType:"image/svg+xml",body:art});
    let data={};
    if(key==="/server") data={name:"Cinema",setup_required:false};
    else if(key==="/me") data={id:1,username:"Viewer",is_admin:admin};
    else if(key==="/libraries") data=[{id:1,name:"Movies",kind:"movies",item_count:1}];
    else if(key==="/items/1") data={item,files,ancestors:[],children:[]};
    else if(key==="/items/1/tags") data={tags:[]};
    else if(key==="/tags") data={tags:[]};
    else if(key==="/items/1/annotations") await lists;
    else if(key==="/dvr/reminders/due") data=[];
    return route.fulfill({contentType:"application/json",body:JSON.stringify(data)});
  });
  await page.goto("http://item-actions.test/#/item/1",{waitUntil:"domcontentloaded"});
  await page.waitForSelector("#main .btnplay");
  return page;
}
const keep=(page,name)=>output?page.screenshot({path:path.join(output,`${name}.png`)}):null;
// The page places the menu in its toggle event, which the browser sends after
// the click returns. Measure once that has run.
const openMenu=async page=>{
  await page.evaluate(()=>{
    const menu=document.querySelector("#main details.manage");
    window.menuPlaced=new Promise(done=>menu.addEventListener("toggle",()=>done(),{once:true}));
  });
  await page.click("#main details.manage > summary");
  await page.evaluate(()=>window.menuPlaced);
};
const synopsis=page=>page.evaluate(()=>{
  const text=document.getElementById("item-overview"),more=text.nextElementSibling;
  return {cut:text.scrollHeight>text.clientHeight+1,open:text.hasAttribute("data-open"),
    more:more.matches(".overview-more")&&!more.hidden,label:more.textContent,expanded:more.getAttribute("aria-expanded")};
});

test("an open Manage menu stays on the page when the list buttons arrive and move it",async()=>{
  const browser=await chromium.launch();
  try{
    // Wide enough for the menu before the buttons arrive, and not after.
    const viewport={width:1400,height:900};let arrive;const page=await open(browser,{layout:"catalog",viewport,lists:new Promise(done=>{arrive=done;})});
    const button=()=>page.evaluate(()=>document.querySelector("#main details.manage").getBoundingClientRect().x);
    const menu=()=>page.locator("#main .manage-menu").boundingBox();
    await openMenu(page);
    const before=await button(),first=await menu();
    assert.ok(first.x+first.width<=viewport.width+0.5,JSON.stringify(first));
    arrive();
    await page.waitForSelector("#main .listtoggle");
    assert.ok(await button()>before,"the list buttons push the menu's button along the row");
    const box=await menu();
    assert.ok(box.x>=0&&box.x+box.width<=viewport.width+0.5,`the menu follows its button and stays on the page (${JSON.stringify(box)})`);
    assert.deepEqual(page.problems,[]);
  }finally{await browser.close();}
});

test("the Manage menu is the action row's last control and opens on the page",async()=>{
  const browser=await chromium.launch();
  try{
    for(const layout of ["theater","catalog","classic","marquee","meridian"])for(const viewport of [{width:1440,height:900},{width:390,height:844}]){
      const label=`${layout} ${viewport.width}`,page=await open(browser,{layout,viewport});
      const placed=await page.evaluate(()=>{
        const menu=document.querySelector("#main details.manage"),row=menu&&menu.parentElement;
        return {count:document.querySelectorAll("#main details.manage").length,inRow:!!row&&row.matches(".actions")&&row.contains(document.querySelector("#main .btnplay")),
          last:!!row&&row.lastElementChild===menu,inTrail:!!document.querySelector("#main .pagehead details.manage"),
          text:menu&&menu.querySelector("summary").textContent.trim(),name:menu&&menu.querySelector("summary").getAttribute("aria-label")};
      });
      assert.deepEqual(placed,{count:1,inRow:true,last:true,inTrail:false,text:"⋯",name:"Manage Salt Road"},label);
      await openMenu(page);
      const box=await page.locator("#main .manage-menu").boundingBox();
      assert.ok(box&&box.x>=0&&box.x+box.width<=viewport.width+0.5,`${label}: the open menu is inside the page (${JSON.stringify(box)})`);
      // Reachable means painted and on top, not merely present: a menu below
      // the fold or cut by a clipping hero is neither.
      const reach=await page.evaluate(()=>{
        const menu=document.querySelector("#main .manage-menu"),tools=Array.from(menu.querySelectorAll("button"));
        const onTop=tool=>{tool.scrollIntoView({block:"nearest"});const r=tool.getBoundingClientRect();return menu.contains(document.elementFromPoint(r.left+r.width/2,r.top+r.height/2));};
        return {tools:tools.length,first:onTop(tools[0]),last:onTop(tools[tools.length-1])};
      });
      assert.ok(reach.tools>=3&&reach.first&&reach.last,`${label}: every tool in the menu can be reached (${JSON.stringify(reach)})`);
      if(layout==="theater"&&viewport.width===1440)assert.ok(box.y>=0&&box.y+box.height<=viewport.height,`${label}: the row ends the first screen, so the menu opens upward and stays on it (${JSON.stringify(box)})`);
      await keep(page,`manage-${layout}-${viewport.width}`);
      assert.deepEqual(page.problems,[],label);
      await page.close();
    }
    const viewer=await open(browser,{admin:false});
    assert.equal(await viewer.locator("#main details.manage").count(),0,"a viewer with nothing to manage has no menu");
    await viewer.close();
  }finally{await browser.close();}
});

test("a clamped synopsis opens in place, from the text or from More",async()=>{
  const browser=await chromium.launch();
  try{
    for(const layout of ["theater","marquee"]){
      const page=await open(browser,{layout});
      await page.waitForSelector("#main .overview-more:not([hidden])");
      assert.deepEqual(await synopsis(page),{cut:true,open:false,more:true,label:"More",expanded:"false"},`${layout}: clamped`);
      assert.equal(await page.evaluate(()=>document.getElementById("item-overview").parentElement.matches(".dhead, .th-fg")),true,`${layout}: the layout still places the paragraph itself`);
      await keep(page,`synopsis-${layout}-closed`);
      await page.click("#item-overview");
      assert.deepEqual(await synopsis(page),{cut:false,open:true,more:true,label:"Less",expanded:"true"},`${layout}: a click on the text opens it`);
      await keep(page,`synopsis-${layout}-open`);
      await page.focus("#main .overview-more");await page.keyboard.press("Enter");
      await page.waitForFunction(()=>!document.getElementById("item-overview").hasAttribute("data-open"));
      assert.deepEqual(await synopsis(page),{cut:true,open:false,more:true,label:"More",expanded:"false"},`${layout}: the button closes it from the keyboard`);
      // Selecting the text to copy it leaves it as it is.
      await page.evaluate(()=>{const range=document.createRange();range.selectNodeContents(document.getElementById("item-overview"));getSelection().removeAllRanges();getSelection().addRange(range);});
      await page.click("#item-overview");
      assert.equal((await synopsis(page)).open,false,`${layout}: a click that ends a selection does not open it`);
      assert.deepEqual(page.problems,[],layout);
      await page.close();
    }
    const short=await open(browser,{overview:"A cartographer goes home."});
    assert.deepEqual(await synopsis(short),{cut:false,open:false,more:false,label:"More",expanded:"false"},"a synopsis that fits has no control");
    await short.click("#item-overview");
    assert.equal((await synopsis(short)).open,false,"and a click on it does nothing");
    await short.close();
    const whole=await open(browser,{layout:"classic"});
    assert.equal((await synopsis(whole)).more,false,"a layout that shows the whole synopsis has no control");
    // Switching layout rebuilds the page in place; the new paragraph is measured too.
    await whole.evaluate(()=>setLayout("theater"));
    await whole.waitForSelector("#main .th-detail .overview-more:not([hidden])");
    await whole.click("#item-overview");
    assert.equal((await synopsis(whole)).open,true,"a layout switch to one that clamps brings the control with it");
    assert.deepEqual(whole.problems,[],"layout switch");
    await whole.close();
  }finally{await browser.close();}
});
