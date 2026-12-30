"use strict";
// Playback info in a real browser with real local playback (shipped assets,
// intercepted server). PLAYBACK-INFO-DESIGN.md §9 item 4: Info → topic →
// Overview → strip → reopen → close with pointer and keyboard; Back and
// Escape close from any depth and return focus to Info without pausing or
// seeking; docking changes neither the player's size nor the stream.
// WATCH_MEDIA must be a local H.264 MP4 at least 60 s long.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright");
const {test}=require("node:test");
const assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path");
const root=path.resolve(__dirname,"../../crates/plurxd/src/web");
const media=fs.readFileSync(process.env.WATCH_MEDIA);
const output=process.env.PLAYBACK_INFO_SCREENSHOTS;
if(output)fs.mkdirSync(output,{recursive:true});
const movie={id:"20",title:"Beyond the horizon",kind:"movie",library_id:"1",year:2026,runtime_ms:120000,
  overview:"Two travellers set out across an unfamiliar coastline.",watch:{position_ms:0,watched:false}};
const file={id:"120",filename:"Coast.mp4",available:true,duration_ms:120000,size:media.length,video_codec:"h264",width:1280,height:720};

async function openPlayer(viewport){
  const browser=await chromium.launch({headless:true,channel:process.env.PLAYWRIGHT_CHANNEL||undefined});
  const page=await browser.newPage({viewport});
  const errors=[],decisions=[],requests=[];
  page.on("pageerror",e=>errors.push(e.message));
  page.on("console",m=>{if(m.type()==="error")errors.push(m.text());});
  page.on("request",r=>requests.push(r.url().replace("http://pbinfo.test","")));
  await page.addInitScript(()=>{localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_layout","classic");});
  await page.route("http://pbinfo.test/**",async route=>{
    const u=new URL(route.request().url()),p=u.pathname,k=p.replace("/api/v1","");
    if(p==="/")return route.fulfill({contentType:"text/html",body:fs.readFileSync(path.join(root,"index.html"))});
    if(p.startsWith("/assets/")){const f=path.join(root,p.slice(8));return fs.existsSync(f)?route.fulfill({contentType:p.endsWith(".css")?"text/css":"text/javascript",body:fs.readFileSync(f)}):route.fulfill({status:404,body:""});}
    if(p==="/fixture.mp4"){
      const range=route.request().headers().range;
      if(range){const m=/bytes=(\d+)-(\d*)/.exec(range),start=Number(m[1]),end=m[2]?Math.min(Number(m[2]),media.length-1):media.length-1;
        return route.fulfill({status:206,contentType:"video/mp4",headers:{"accept-ranges":"bytes","content-range":`bytes ${start}-${end}/${media.length}`},body:media.subarray(start,end+1)});}
      return route.fulfill({contentType:"video/mp4",headers:{"accept-ranges":"bytes"},body:media});
    }
    let answer={};
    if(k==="/server")answer={name:"Cinema",version:"dev",setup_required:false};
    else if(k==="/me")answer={id:"1",username:"Viewer",is_admin:false};
    else if(k==="/libraries")answer=[{id:"1",name:"Cinema",kind:"movie"}];
    else if(k==="/items/20")answer={item:movie,files:[file],children:[],ancestors:[]};
    else if(k.includes("/decision")){decisions.push(k);answer={method:"direct_play",play_url:"/fixture.mp4",
      source:{video_codec:"h264",video_profile:"High",width:1280,height:720,duration_ms:120000,container:"mov,mp4,m4a,3gp,3g2,mj2"},
      audio:[],subtitles:[],ladder:[],reasons:[],delivered_dynamic_range:"sdr",
      sent_stream:{session:{kind:"direct_file",id:"120"},packaging:{value:"file",basis:"planned"}}};}
    else if(k==="/activity")answer={streams:0,scanning:0};
    else if(k==="/dvr/overview")answer={counts:{},active:[],availability:"complete"};
    else if(k==="/dvr/reminders")answer={rows:[]};
    return route.fulfill({contentType:"application/json",body:JSON.stringify(answer)});
  });
  try{
  await page.goto("http://pbinfo.test/#/item/20");
  await page.waitForFunction(()=>WATCH_ITEM_PAGE?.item.id==="20");
  // Played from outside the item route, the player takes the whole window.
  await page.evaluate(()=>{history.replaceState(null,"","#/");const p=WATCH_ITEM_PAGE;
    return play(p.playable.id,p.item.title,0,p.playable.duration_ms,playbackMetaFor(p,p.playable));});
  await page.waitForFunction(()=>document.getElementById("video").readyState>=2);
  await page.evaluate(()=>document.getElementById("video").play());
  await page.waitForFunction(()=>PLAYER?.started&&PLAYER.ttffMs!=null&&!document.getElementById("ploading").classList.contains("on"));
  await page.waitForFunction(()=>document.getElementById("video").currentTime>0.5);
  }catch(error){
    const state=await page.evaluate(()=>({hash:location.hash,item:WATCH_ITEM_PAGE?.item?.id,watch:WATCH?.mode,
      started:PLAYER?.started,ttff:PLAYER?.ttffMs,ready:document.getElementById("video")?.readyState,
      loading:document.getElementById("ploading")?.classList.contains("on"),time:document.getElementById("video")?.currentTime,
      src:document.getElementById("video")?.currentSrc,err:document.getElementById("video")?.error?.message,msg:document.getElementById("ploading")?.innerText})).catch(e=>e.message);
    await browser.close();
    throw new Error(`${error.message}\nstate ${JSON.stringify(state)}\nerrors ${JSON.stringify(errors)}\nrequests ${JSON.stringify(requests.filter(r=>!r.startsWith("/assets/")))}`);
  }
  return {browser,page,errors,decisions};
}
const geometry=page=>page.evaluate(()=>{const v=document.getElementById("video"),pl=document.getElementById("player");
  return {video:v.getBoundingClientRect().toJSON(),player:pl.getBoundingClientRect().toJSON(),time:v.currentTime,paused:v.paused,
    active:document.activeElement?.id||document.activeElement?.dataset?.piTab||document.activeElement?.dataset?.piAction||document.activeElement?.tagName};});
const shot=async(page,name)=>{if(output)await page.screenshot({path:path.join(output,`${name}.png`)});};

test("playback text meets 4.5 to 1 in every shipped palette and appearance",async()=>{
  const {browser,page}=await openPlayer({width:1440,height:810});
  try{
    const failures=await page.evaluate(()=>{
      const hex=rgb=>"#"+rgb.match(/\d+/g).slice(0,3).map(v=>Number(v).toString(16).padStart(2,"0")).join("");
      const failures=[];
      for(const theme of Object.keys(THEMES))for(const mode of ["dark","light"]){
        if(!THEMES[theme][mode])continue;
        localStorage.setItem("plurx_theme",theme);
        localStorage.setItem("plurx_appearance",mode);
        applyTheme();
        for(const id of ["statsov","pistrip"]){
          const host=document.getElementById(id),bg=hex(getComputedStyle(host).backgroundColor);
          for(const role of ["strong","neutral","info","ok","warn","bad","accent"]){
            const probe=document.createElement("span");
            probe.className="pi-"+role;
            host.append(probe);
            const fg=hex(getComputedStyle(probe).color);
            probe.remove();
            if(themeContrast(fg,bg)<4.5)failures.push({theme,mode,id,role,fg,bg});
          }
        }
      }
      return failures;
    });
    assert.deepEqual(failures,[]);
  }finally{await browser.close();}
});

test("keyboard: Info opens the docked panel, Tab walks out of it, the arrows beside it seek, Escape returns to Info without pausing or seeking",async()=>{
  const {browser,page,errors,decisions}=await openPlayer({width:1440,height:810});
  try{
    const before=await geometry(page);
    const asked=decisions.length;
    await page.evaluate(()=>{playerActivity();document.getElementById("statsbtn").focus();});
    await page.keyboard.press("Enter");
    await page.waitForFunction(()=>document.getElementById("statsov").classList.contains("on"));
    const open=await page.evaluate(()=>({form:PI_PLAYER.form,page:PI_PLAYER.page,docked:document.getElementById("player").classList.contains("pi-docked"),
      tab:document.activeElement?.dataset?.piTab||null,selected:document.querySelector('#statsov [aria-selected="true"]')?.dataset.piTab,
      expanded:document.getElementById("statsbtn").getAttribute("aria-expanded"),text:document.getElementById("statsov").innerText}));
    assert.deepEqual([open.form,open.page,open.docked,open.tab,open.selected,open.expanded],["dock","overview",true,"overview","overview","true"]);
    assert.match(open.text,/Direct Play/);
    assert.match(open.text,/This browser plays the file as stored\./);
    assert.doesNotMatch(open.text,/Not reported|Unavailable/);
    // Flat sections: the rules under the tabs and between topic rows have
    // square ends, and the selected tab's own indicator is its underline.
    const rules=await page.evaluate(()=>{const radius=el=>{const c=getComputedStyle(el);
      return [c.borderTopLeftRadius,c.borderTopRightRadius,c.borderBottomRightRadius,c.borderBottomLeftRadius].join(" ");};
      const tab=document.querySelector('#statsov [aria-selected="true"]'),row=document.querySelector("#statsov .pi-trow");
      return {tab:radius(tab),row:radius(row),underline:getComputedStyle(tab).borderBottomWidth,rule:getComputedStyle(row).borderTopWidth,
        focusedTab:(tab.focus(),radius(tab)),focusedRow:(row.focus(),radius(row))};});
    assert.deepEqual(rules,{tab:"0px 0px 0px 0px",row:"0px 0px 0px 0px",underline:"2px",rule:"1px",
      focusedTab:"0px 0px 0px 0px",focusedRow:"0px 0px 0px 0px"});
    await page.evaluate(()=>document.querySelector('#statsov [aria-selected="true"]').focus());
    const docked=await geometry(page);
    assert.equal(docked.video.height,before.video.height,"docking keeps the picture's height, so Auto's ceiling is unchanged");
    assert.deepEqual(docked.player,before.player,"docking does not resize the player");
    assert.equal(Math.round(docked.video.width),Math.round(before.player.width-456),"the picture refits beside the 456 px panel");
    assert.equal(decisions.length,asked,"docking does not ask for another stream");
    assert.equal(docked.paused,false);
    await shot(page,"keyboard-overview-docked");
    // Arrows move focus through the panel's controls; Enter activates.
    await page.keyboard.press("ArrowRight");
    assert.equal(await page.evaluate(()=>document.activeElement?.dataset?.piTab),"picture");
    await page.keyboard.press("Enter");
    await page.waitForFunction(()=>PI_PLAYER.page==="picture");
    const picture=await page.evaluate(()=>document.querySelector("#statsov .pi-body").innerText);
    assert.match(picture,/File, sent unchanged/i);
    assert.match(picture,/1280×720/);
    // The docked panel sits beside the picture and is not modal: Tab walks
    // out of it rather than cycling (the sheets, which cover the controls, cycle).
    assert.equal(await page.evaluate(()=>document.getElementById("statsov").getAttribute("aria-modal")),"false");
    const walk=[];
    for(let i=0;i<30;i++){await page.keyboard.press("Tab");walk.push(await page.evaluate(()=>{const a=document.activeElement;
      return (document.getElementById("statsov").contains(a)?"in:":"out:")+a.tagName+"."+(a.className||"")+(a.dataset.piTab||a.dataset.piAction||a.dataset.piOpen||a.id||"");}));}
    assert.ok(walk.some(step=>step.startsWith("out:")),`Tab leaves the docked panel: ${walk.join(" ")}`);
    assert.equal(await page.evaluate(()=>PI_PLAYER.open),true,"leaving it does not close it");
    await page.evaluate(()=>document.querySelector('#statsov [aria-selected="true"]').focus());
    for(let i=0;i<6;i++)await page.keyboard.press("ArrowDown");
    assert.equal(await page.evaluate(()=>document.getElementById("statsov").contains(document.activeElement)),true,"arrows stay inside the panel");
    // Diagnostics, then Escape from that depth.
    await page.evaluate(()=>playbackInfoGo(PI_PLAYER,"diagnostics"));
    const diagnostics=await page.evaluate(()=>document.querySelector("#statsov .pi-body").innerText);
    assert.match(diagnostics,/Copy report/);
    assert.match(diagnostics,/DATA AVAILABILITY|Data availability/i);
    await shot(page,"keyboard-diagnostics-docked");
    const deep=await geometry(page);
    await page.keyboard.press("Escape");
    await page.waitForFunction(()=>!document.getElementById("statsov").classList.contains("on"));
    const closed=await geometry(page);
    assert.equal(closed.active,"statsbtn","focus returns to the Info control");
    assert.equal(closed.paused,false,"closing does not pause");
    assert.ok(closed.time>=deep.time&&closed.time-deep.time<2,`closing does not seek (${deep.time} → ${closed.time})`);
    assert.equal(await page.evaluate(()=>document.getElementById("player").classList.contains("pi-docked")),false);
    assert.deepEqual((await geometry(page)).video,before.video,"the picture returns to its full width");
    assert.equal(decisions.length,asked);
    // With focus on the transport beside a docked panel the arrows seek as
    // they do without it; Escape closes the panel first, and does not leave
    // the player, pause or seek.
    await page.evaluate(()=>{playerActivity();toggleStats();});
    await page.waitForFunction(()=>PI_PLAYER.open&&PI_PLAYER.form==="dock");
    await page.evaluate(()=>{playerActivity();document.getElementById("pbplay").focus();});
    assert.equal(await page.evaluate(()=>playerInputState()),"transport");
    const atSeek=(await geometry(page)).time;
    await page.keyboard.press("ArrowRight");
    await page.waitForFunction(t=>document.getElementById("video").currentTime>=t+5,atSeek);
    assert.equal(await page.evaluate(()=>PI_PLAYER.open),true,"the seek leaves the panel open");
    const seeked=await geometry(page);
    await page.keyboard.press("Escape");
    await page.waitForFunction(()=>!PI_PLAYER.open);
    const back=await geometry(page);
    assert.equal(await page.evaluate(()=>document.getElementById("modal").classList.contains("open")),true,"Escape closed the panel, not the player");
    assert.equal(back.paused,false);
    assert.ok(back.time>=seeked.time&&back.time-seeked.time<2,`Escape does not seek (${seeked.time} → ${back.time})`);
    assert.equal(back.active,"statsbtn");
    // The i key toggles it too, and reopens on the page the stored value names.
    await page.evaluate(()=>{localStorage.setItem("plurx_stats_mode","debug");});
    await page.keyboard.press("i");
    await page.waitForFunction(()=>PI_PLAYER.open);
    assert.equal(await page.evaluate(()=>PI_PLAYER.page),"diagnostics");
    await page.keyboard.press("i");
    await page.waitForFunction(()=>!PI_PLAYER.open);
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test("pointer: Info → topic → Overview → strip → Expand → close",async()=>{
  const {browser,page,errors}=await openPlayer({width:1440,height:810});
  try{
    await page.evaluate(()=>playerActivity());
    await page.locator("#statsbtn").click();
    await page.waitForFunction(()=>PI_PLAYER.open);
    await page.locator('#statsov .pi-trow[data-pi-open="health"]').click();
    assert.equal(await page.evaluate(()=>PI_PLAYER.page),"health");
    const health=await page.evaluate(()=>document.querySelector("#statsov .pi-body").innerText);
    assert.match(health,/Device buffer/);
    assert.match(health,/no server conversion is running/i);
    assert.equal(await page.evaluate(()=>localStorage.getItem("plurx_stats_mode")),"details");
    // Copy report on an origin without a clipboard says it could not copy.
    await page.locator('#statsov [data-pi-tab="diagnostics"]').click();
    await page.locator('#statsov [data-pi-action="copy"]').click();
    await page.waitForFunction(()=>/Couldn't copy/.test(document.querySelector('#statsov [data-pi-action="copy"]').innerText));
    await page.locator('#statsov [data-pi-tab="overview"]').click();
    assert.equal(await page.evaluate(()=>PI_PLAYER.page),"overview");
    // Pin: the strip replaces the panel and the stored value becomes Compact.
    await page.locator('#statsov [data-pi-action="pin"]').click();
    await page.waitForFunction(()=>!PI_PLAYER.open&&!document.getElementById("pistrip").hidden);
    const strip=await page.evaluate(()=>{const s=document.getElementById("pistrip"),r=s.getBoundingClientRect();
      return {text:s.innerText.replace(/\s+/g," "),height:r.height,bg:getComputedStyle(s).backgroundColor,
        mode:localStorage.getItem("plurx_stats_mode"),active:document.activeElement?.id,
        targets:[...s.querySelectorAll("button")].map(b=>{const x=b.getBoundingClientRect();return [x.width,x.height];})};});
    assert.match(strip.text,/Direct Play/);
    assert.match(strip.text,/Buffer \d+\.\d s/);
    assert.ok(strip.height<=64,"one line");
    assert.doesNotMatch(strip.bg,/rgba\(.*, 0\.\d+\)/,"opaque");
    assert.equal(strip.mode,"mini");
    assert.equal(strip.active,"statsbtn");
    for(const [w,h] of strip.targets)assert.ok(w>=44&&h>=44,`strip buttons are 44 px targets (${w}×${h})`);
    await page.evaluate(()=>{document.getElementById("player").classList.add("idle");});
    assert.equal(await page.locator("#pistrip").isVisible(),true,"the strip stays while the controls hide");
    await shot(page,"pointer-strip");
    // Opening the panel over a pinned strip and browsing it keeps Compact.
    await page.evaluate(()=>{document.getElementById("player").classList.remove("idle");playerActivity();});
    await page.locator("#statsbtn").click();
    await page.waitForFunction(()=>PI_PLAYER.open);
    await page.locator('#statsov [data-pi-tab="picture"]').click();
    assert.deepEqual(await page.evaluate(()=>[PI_PLAYER.pinned,localStorage.getItem("plurx_stats_mode"),localStorage.getItem("plurx_stats_topic")]),
      [true,"mini","picture"]);
    await page.keyboard.press("Escape");
    await page.waitForFunction(()=>!PI_PLAYER.open&&!document.getElementById("pistrip").hidden);
    await page.locator('#pistrip [data-pi-action="expand"]').click();
    await page.waitForFunction(()=>PI_PLAYER.open&&document.getElementById("pistrip").hidden);
    assert.equal(await page.evaluate(()=>[PI_PLAYER.page,localStorage.getItem("plurx_stats_mode")].join()),"overview,standard");
    await page.locator('#statsov [data-pi-action="close"]').click();
    await page.waitForFunction(()=>!PI_PLAYER.open);
    assert.equal(await page.evaluate(()=>document.activeElement?.id),"statsbtn");
    // Compact pins the strip again on the next playback.
    await page.evaluate(()=>{localStorage.setItem("plurx_stats_mode","mini");playbackInfoPlayerAttached();});
    assert.equal(await page.locator("#pistrip").isVisible(),true);
    await page.locator('#pistrip [data-pi-action="unpin"]').click();
    assert.equal(await page.locator("#pistrip").isVisible(),false);
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test("dropped frames during real playback put the sentence on Overview and Playback health, and focus stays",async()=>{
  const {browser,page,errors,decisions}=await openPlayer({width:1440,height:810});
  try{
    await page.evaluate(()=>{playerActivity();document.getElementById("statsbtn").focus();});
    await page.keyboard.press("Enter");
    await page.waitForFunction(()=>document.querySelector('#statsov [data-pi-key="topic:health"]'));
    await page.waitForFunction(()=>bufferRunway(document.getElementById("video"))>=12);
    const row=()=>page.evaluate(()=>{const r=document.querySelector('#statsov [data-pi-key="topic:health"]');
      return {text:r.innerText,label:r.getAttribute("aria-label"),glyphs:r.querySelectorAll(".pi-line svg").length,focused:document.activeElement===r};});
    assert.doesNotMatch((await row()).text,/Frames keep/);
    // The browser's own counter, with a steady loss added from here on.
    await page.evaluate(()=>{const v=document.getElementById("video"),from=performance.now(),real=v.getVideoPlaybackQuality.bind(v);
      v.getVideoPlaybackQuality=()=>{const q=real();return {totalVideoFrames:q.totalVideoFrames,corruptedVideoFrames:0,
        droppedVideoFrames:q.droppedVideoFrames+Math.floor((performance.now()-from)/200)};};
      document.querySelector('#statsov [data-pi-key="topic:health"]').focus();});
    const asked=decisions.length;
    await page.waitForFunction(()=>/Frames keep dropping during playback/.test(document.querySelector('#statsov [data-pi-key="topic:health"]').innerText),null,{timeout:15000});
    const shown=await row();
    assert.match(shown.text,/s buffered · 0 interruptions/);
    assert.match(shown.label,/^Playback health, [\d.]+ seconds buffered, 0 interruptions, warning, frames keep dropping during playback$/);
    assert.deepEqual([shown.glyphs,shown.focused],[1,true],"its own glyph, and the row keeps focus");
    await shot(page,"finding-overview");
    await page.keyboard.press("Enter");
    await page.waitForFunction(()=>PI_PLAYER.page==="health");
    const health=await page.evaluate(()=>document.querySelector("#statsov .pi-body").innerText);
    assert.match(health,/^(Warning:\s*)?Frames keep dropping during playback\./);
    // This title offers no lower quality, so nothing is suggested.
    assert.doesNotMatch(health,/Try a lower quality/);
    await page.evaluate(()=>{PLAYER.ladder=[{height:480,total_kbps:2000}];updateStats();});
    await page.waitForFunction(()=>/Try a lower quality\./.test(document.querySelector("#statsov .pi-body").innerText));
    await shot(page,"finding-health");
    assert.equal(await page.evaluate(()=>document.getElementById("video").paused),false);
    assert.equal(decisions.length,asked,"the sentence never changes the stream");
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test("under the docking threshold the panel is a sheet and the picture keeps its box",async()=>{
  const {browser,page,errors}=await openPlayer({width:1200,height:760});
  try{
    const before=await geometry(page);
    await page.evaluate(()=>{playerActivity();toggleStats();});
    await page.waitForFunction(()=>PI_PLAYER.open);
    const sheet=await page.evaluate(()=>({form:PI_PLAYER.form,docked:document.getElementById("player").classList.contains("pi-docked"),
      rect:document.getElementById("statsov").getBoundingClientRect().toJSON(),tabs:!!document.querySelector("#statsov .pi-tabs"),
      focus:document.activeElement?.dataset?.piOpen||null}));
    assert.deepEqual([sheet.form,sheet.docked,sheet.tabs],["side",false,false]);
    // The sheet covers the controls, so it is modal and Tab cycles inside it.
    assert.equal(await page.evaluate(()=>document.getElementById("statsov").getAttribute("aria-modal")),"true");
    assert.equal(await page.evaluate(()=>playerInputState()),"info");
    for(let i=0;i<20;i++){await page.keyboard.press("Tab");
      assert.equal(await page.evaluate(()=>document.getElementById("statsov").contains(document.activeElement)),true,"Tab stays in the sheet");}
    await page.evaluate(()=>document.querySelector('#statsov .pi-trow[data-pi-open="picture"]').focus());
    assert.equal(sheet.focus,"picture","focus starts on the first topic row");
    assert.deepEqual((await geometry(page)).video,before.video);
    await shot(page,"sheet-overview-1200");
    await page.keyboard.press("Enter");
    await page.waitForFunction(()=>PI_PLAYER.page==="picture");
    assert.equal(await page.evaluate(()=>document.activeElement?.dataset?.piAction),"back");
    await page.keyboard.press("Enter");
    await page.waitForFunction(()=>PI_PLAYER.page==="overview");
    assert.equal(await page.evaluate(()=>document.activeElement?.dataset?.piOpen),"picture","the chevron hands focus back to its row");
    await page.locator('#statsov .pi-trow[data-pi-open="diagnostics"]').click();
    await page.keyboard.press("Escape");
    await page.waitForFunction(()=>!PI_PLAYER.open);
    assert.equal(await page.evaluate(()=>document.activeElement?.id),"statsbtn");
    assert.equal((await geometry(page)).paused,false);
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

// A page longer than its panel reads to the end and back from the keyboard.
// The tabs and header buttons sit beside the scroller, not in it, so a Page
// Down left to the browser scrolled the title page behind the player.
function longPageByKeyboard(viewport,form){
  return async()=>{
    const {browser,page,errors}=await openPlayer(viewport);
    try{
      await page.evaluate(()=>{playerActivity();toggleStats();playbackInfoGo(PI_PLAYER,"diagnostics");});
      const read=()=>page.evaluate(()=>{const b=document.querySelector("#statsov .pi-body"),a=document.activeElement;
        return {form:PI_PLAYER.form,top:Math.round(b.scrollTop),end:b.scrollHeight-b.clientHeight,view:b.clientHeight,behind:window.scrollY,
          inside:document.getElementById("statsov").contains(a),at:a.dataset.piTab||a.dataset.piAction||a.dataset.piOpen||a.tagName};});
      const press=async key=>{await page.keyboard.press(key);await page.waitForTimeout(60);return read();};
      const start=await read(),home=form==="dock"?"diagnostics":"back";
      assert.deepEqual([start.form,start.at,start.top],[form,home,0]);
      assert.ok(start.end>100,`the page is longer than the panel (${JSON.stringify(start)})`);
      // Page keys, from the header and from a control inside the page.
      for(const from of [`[data-pi-key="${form==="dock"?"tab:diagnostics":"act:back"}"]`,'[data-pi-action="copy"]']){
        await page.evaluate(sel=>document.querySelector("#statsov "+sel).focus(),from);
        const focus=(await read()).at;
        let now=await press("PageDown");
        assert.ok(now.top>0,`Page Down scrolls the page from ${from} (${JSON.stringify(now)})`);
        assert.ok(now.top<now.view,"a page at a time, with nothing skipped");
        for(let i=0;i<6&&now.top<now.end-1;i++)now=await press("PageDown");
        assert.ok(now.top>=now.end-1,`Page Down reaches the end (${JSON.stringify(now)})`);
        for(let i=0;i<7&&now.top>0;i++)now=await press("PageUp");
        assert.equal(now.top,0,"Page Up returns to the start");
        assert.ok((now=await press("End")).top>=now.end-1,"End");
        assert.equal((now=await press("Home")).top,0,"Home");
        assert.equal(now.at,focus,"the page keys leave focus where it was");
      }
      // Arrows: Down reaches the page's control, then reads on; Up reads back.
      await page.evaluate(sel=>document.querySelector("#statsov "+sel).focus(),`[data-pi-key="${form==="dock"?"tab:diagnostics":"act:back"}"]`);
      let now=start,last=0;
      for(let i=0;i<40&&now.top<now.end-1;i++){now=await press("ArrowDown");
        assert.ok(now.top>=last&&now.top-last<now.view,"Down only moves on");last=now.top;assert.equal(now.inside,true);}
      assert.ok(now.top>=now.end-1,`Down reads to the end (${JSON.stringify(now)})`);
      for(let i=0;i<40&&now.top>0;i++){now=await press("ArrowUp");assert.ok(now.top<=last,"Up only moves back");last=now.top;}
      assert.equal(now.top,0,"Up reads back to the start");
      assert.equal(now.at,"copy");
      assert.equal((await press("ArrowUp")).at,form==="dock"?home:"close","then Up leaves the page for the header");
      assert.equal(now.behind,0,"the page behind the player never moved");
      const before=await geometry(page);
      assert.equal(before.paused,false);
      await press("PageDown");
      await page.keyboard.press("Escape");
      await page.waitForFunction(()=>!PI_PLAYER.open);
      const closed=await geometry(page);
      assert.equal(closed.active,"statsbtn");
      assert.equal(closed.paused,false);
      assert.ok(closed.time>=before.time&&closed.time-before.time<3,"reading does not seek");
      assert.deepEqual(errors,[]);
    }finally{await browser.close();}
  };
}
test("a long page reads to the end and back by keyboard in the docked panel",longPageByKeyboard({width:1440,height:640},"dock"));
test("a long page reads to the end and back by keyboard in the bottom sheet",longPageByKeyboard({width:420,height:860},"bottom"));

test("Down after Page Down never scrolls the page back to a half-passed row",async()=>{
  const {browser,page}=await openPlayer({width:1440,height:330});
  try{
    await page.evaluate(()=>{playerActivity();toggleStats();playbackInfoGo(PI_PLAYER,"overview");});
    const top=()=>page.evaluate(()=>document.querySelector("#statsov .pi-body").scrollTop);
    await page.keyboard.press("PageDown");
    let last=await top();
    assert.ok(last>0);
    for(let i=0;i<4;i++){await page.keyboard.press("ArrowDown");const now=await top();assert.ok(now>=last,`${last} → ${now}`);last=now;}
  }finally{await browser.close();}
});

test("Down leaves any tab for the page, and a page without controls still scrolls",async()=>{
  const {browser,page}=await openPlayer({width:1440,height:420});
  try{
    await page.evaluate(()=>{playerActivity();toggleStats();playbackInfoGo(PI_PLAYER,"picture");});
    const read=()=>page.evaluate(()=>{const b=document.querySelector("#statsov .pi-body");
      return {top:Math.round(b.scrollTop),end:b.scrollHeight-b.clientHeight,at:document.activeElement?.dataset.piTab||null};});
    let now=await read();
    assert.ok(now.end>1,`Picture overflows at this height (${JSON.stringify(now)})`);
    for(let i=0;i<40&&now.top<now.end-1;i++){await page.keyboard.press("ArrowDown");now=await read();assert.equal(now.at,"picture");}
    assert.ok(now.top>=now.end-1);
    for(let i=0;i<40&&now.top>0;i++){await page.keyboard.press("ArrowUp");now=await read();}
    assert.deepEqual([now.top,now.at],[0,"picture"]);
    await page.keyboard.press("ArrowRight");
    assert.notEqual((await read()).at,"picture","Left and Right still move along the tabs");
  }finally{await browser.close();}
});

// Any player box under 1356 px gets the side sheet: the fault notice and the
// buffering indicator must stay beside it, not under it.
function sideSheetSurfaces(viewport){
  return async()=>{
    const {browser,page,errors}=await openPlayer(viewport);
    try{
      await page.evaluate(()=>{playerActivity();toggleStats();});
      await page.waitForFunction(()=>PI_PLAYER.open);
      await page.waitForTimeout(400);
      // One surface at a time, as the presenter draws them (a notice or an
      // indicator, never both).
      const show=which=>page.evaluate(which=>{
        const notice=document.getElementById("psurface"),indicator=document.getElementById("pindicator");
        document.getElementById("psurfText").textContent="The server is taking longer than usual";
        document.getElementById("psurfSub").textContent="Waiting for segment 214";
        document.getElementById("psurfAct").innerHTML='<button type="button">Retry</button>';
        document.getElementById("pindText").textContent="Buffering";
        notice.classList.toggle("on",which==="notice");indicator.classList.toggle("on",which==="indicator");
        const el=which==="notice"?notice:indicator,r=el.getBoundingClientRect();
        const panel=document.getElementById("statsov").getBoundingClientRect();
        // What a pointer at the surface's centre reaches.
        const at=document.elementFromPoint(r.left+r.width/2,r.top+r.height/2);
        return {form:PI_PLAYER.form,panel:panel.toJSON(),rect:r.toJSON(),onTop:!!at&&el.contains(at)};},which);
      for(const which of ["notice","indicator"]){
        const placed=await show(which);
        assert.equal(placed.form,"side");
        assert.ok(placed.rect.width>0,`${which} is drawn`);
        assert.ok(placed.rect.right<=placed.panel.left+0.5,`the ${which} ends before the sheet (${placed.rect.right} > ${placed.panel.left})`);
        assert.equal(placed.onTop,true,`nothing covers the ${which}`);
        await shot(page,`side-sheet-${which}-${viewport.width}`);
      }
      assert.deepEqual(errors,[]);
    }finally{await browser.close();}
  };
}
test("at 1280 px the side sheet leaves the fault notice and the buffering indicator visible",sideSheetSurfaces({width:1280,height:720}));
test("at 700 px the side sheet leaves the fault notice and the buffering indicator visible",sideSheetSurfaces({width:700,height:500}));

// A paired phone (or the television's CEC remote) reads an open panel: the
// direction pad moves through it and Back closes it. Nothing else is offered.
const remoteState=page=>page.evaluate(()=>{const s=cinemaRemoteSafeState();
  return {route:s.route,blocked:s.blocked,caps:s.capabilities,label:s.focused_label,playback:s.playback};});
// The receiver's own two steps: the capability check, then the dispatch.
const fromPhone=(page,action,state=null)=>page.evaluate(({action,state})=>{const s=cinemaRemoteSafeState();
  return cinemaRemoteSemanticCheck(action,s)||CinemaRemote.dispatch(action,{...(state||s),source:"network"});},{action,state});
const reading={route:"playback",blocked:false,caps:["navigate","back"],label:null,playback:null};
const restricted={route:"restricted",blocked:true,caps:[],label:null,playback:null};
async function readsFromPhone(page,panel){
  const read=()=>page.evaluate(panel=>{const b=document.querySelector(panel+" .pi-body");
    return {top:b.scrollTop,end:b.scrollHeight-b.clientHeight,behind:scrollY};},panel);
  const context=()=>page.evaluate(()=>CinemaRemote.snapshot().context_revision),held=await context();
  let now=await read();
  assert.ok(now.end>1,`the page is longer than the panel (${JSON.stringify(now)})`);
  for(let i=0;i<60&&now.top<now.end-1;i++){assert.equal(await fromPhone(page,{type:"navigate",direction:"down"}),"applied");now=await read();}
  assert.ok(now.top>=now.end-1,`Down reads to the end (${JSON.stringify(now)})`);
  for(let i=0;i<60&&now.top>0;i++){assert.equal(await fromPhone(page,{type:"navigate",direction:"up"}),"applied");now=await read();}
  assert.deepEqual([now.top,now.behind],[0,0],"Up reads back, and the page behind never moved");
  // The phone stops a held direction when the screen's context changes, so the
  // panel's own refresh, once a second, must not change it.
  await page.waitForTimeout(1300);
  assert.equal(await context(),held,"a held direction keeps reading");
}
function longPageByPhone(viewport,form){
  return async()=>{
    const {browser,page,errors}=await openPlayer(viewport);
    try{
      // Minted before the panel opened, so it must not act on the panel.
      const old=await page.evaluate(()=>CinemaRemote.snapshot());
      await page.evaluate(()=>{playerActivity();toggleStats();playbackInfoGo(PI_PLAYER,"diagnostics");});
      assert.equal(await page.evaluate(()=>PI_PLAYER.form),form);
      assert.deepEqual(await remoteState(page),reading);
      assert.equal(await fromPhone(page,{type:"back"},old),"stale_context");
      const before=await geometry(page);
      // Also with focus on the transport beside a docked panel.
      if(form==="dock")await page.evaluate(()=>document.getElementById("pbplay").focus());
      await readsFromPhone(page,"#statsov");
      // A pending seek is answered before the panel, and not from a phone.
      if(form==="dock"){
        await page.evaluate(()=>{document.getElementById("pseek").focus();PLAYER._seekPending=50;});
        assert.deepEqual(await remoteState(page),restricted);
        assert.equal(await fromPhone(page,{type:"back"}),"restricted_surface");
        assert.deepEqual(await page.evaluate(()=>[PLAYER._seekPending,PI_PLAYER.open]),[50,true]);
        await page.evaluate(()=>{cancelPendingSeek();document.getElementById("pbplay").focus();});
        assert.deepEqual(await remoteState(page),reading);
      }
      // A phone reads; it cannot press what the page offers, or anything else.
      await page.evaluate(()=>{window.copied=0;document.querySelector('#statsov [data-pi-action="copy"]').addEventListener("click",()=>{window.copied++;});
        document.querySelector('#statsov [data-pi-action="copy"]').focus();});
      for(const action of [{type:"select"},{type:"home"},{type:"stop"},{type:"set_playing",playing:false},{type:"seek_relative",seconds:30},{type:"open_tracks",kind:"audio"}]){
        assert.equal(await fromPhone(page,action),"unsupported",action.type);
        assert.equal(await page.evaluate(action=>CinemaRemote.dispatch(action,{...CinemaRemote.snapshot(),source:"local_cec"}),action),"restricted_surface",action.type);
      }
      assert.equal(await page.evaluate(()=>window.copied),0);
      assert.deepEqual(await remoteState(page),reading,"a focused control's text is never published");
      // Anything on top of the panel still locks the phone out.
      await page.evaluate(()=>{const d=document.createElement("dialog");d.id="over";d.innerHTML="<button>One</button>";document.body.append(d);d.showModal();});
      assert.deepEqual(await remoteState(page),restricted);
      assert.equal(await fromPhone(page,{type:"back"}),"restricted_surface");
      await page.evaluate(()=>{document.getElementById("over").close();document.getElementById("over").remove();});
      assert.deepEqual(await remoteState(page),reading);
      assert.equal(await fromPhone(page,{type:"back"}),"applied");
      assert.equal(await page.evaluate(()=>PI_PLAYER.open),false);
      const after=await geometry(page);
      assert.equal(after.active,"statsbtn");
      assert.equal(after.paused,false);
      assert.ok(after.time>=before.time&&after.time-before.time<15,"reading does not seek");
      const open=await remoteState(page);
      assert.ok(open.caps.includes("set_playing")&&open.playback,"closing the panel gives the phone its player controls back");
      assert.deepEqual(errors,[]);
    }finally{await browser.close();}
  };
}
test("a paired phone reads a long page and closes it in the docked panel",longPageByPhone({width:1440,height:640},"dock"));
test("a paired phone reads a long page and closes it in the bottom sheet",longPageByPhone({width:420,height:860},"bottom"));
// Live TV: the panel opened from the page slot follows the picture into
// fullscreen and back, and beside it the Live TV hotkeys still work.
test("Live TV: the open panel follows the picture into fullscreen and back to the page",async()=>{
  const browser=await chromium.launch({headless:true,channel:process.env.PLAYWRIGHT_CHANNEL||undefined});
  const page=await browser.newPage({viewport:{width:1440,height:810}});
  const errors=[];
  page.on("pageerror",e=>errors.push(e.message));
  const now=Math.floor(Date.now()/1000),channels=[{id:"one",guide_number:"7.1",guide_name:"KQED",support:"ready",drm:false}];
  await page.addInitScript(()=>{localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_layout","classic");
    localStorage.setItem("plurx_live_tv_view","grid");});
  await page.route("http://live.test/**",async route=>{
    const u=new URL(route.request().url()),p=u.pathname,k=p.replace("/api/v1","");
    if(p==="/")return route.fulfill({contentType:"text/html",body:fs.readFileSync(path.join(root,"index.html"))});
    // hls.js stands aside; the fixture file plays through the element.
    if(p==="/assets/hls.min.js")return route.fulfill({contentType:"text/javascript",body:"window.Hls=class{static isSupported(){return true;}"+
      "static Events={MANIFEST_PARSED:'manifest',ERROR:'error'};static ErrorTypes={MEDIA_ERROR:'media'};constructor(){this.events={};}"+
      "on(n,f){this.events[n]=f;}loadSource(){}attachMedia(){queueMicrotask(()=>this.events.manifest&&this.events.manifest());}destroy(){}};"});
    if(p.startsWith("/assets/")){const f=path.join(root,p.slice(8));return fs.existsSync(f)?route.fulfill({contentType:p.endsWith(".css")?"text/css":"text/javascript",body:fs.readFileSync(f)}):route.fulfill({status:404,body:""});}
    if(p==="/fixture.mp4"){
      const range=route.request().headers().range;
      if(range){const m=/bytes=(\d+)-(\d*)/.exec(range),start=Number(m[1]),end=m[2]?Math.min(Number(m[2]),media.length-1):media.length-1;
        return route.fulfill({status:206,contentType:"video/mp4",headers:{"accept-ranges":"bytes","content-range":`bytes ${start}-${end}/${media.length}`},body:media.subarray(start,end+1)});}
      return route.fulfill({contentType:"video/mp4",headers:{"accept-ranges":"bytes"},body:media});
    }
    let answer={};
    if(k==="/server")answer={name:"Cinema",version:"dev",setup_required:false};
    else if(k==="/me")answer={id:"1",username:"Viewer",is_admin:false};
    else if(k==="/libraries")answer=[];
    else if(k==="/live-tv/channels")answer={channels,protocols:[1,2],freshness:"fresh"};
    else if(k==="/live-tv/guide")answer={source:"xmltv",freshness:"fresh",channels:[{id:"one",programmes:[{title:"Evening news",start:now-600,end:now+2400}]}]};
    else if(k==="/live-tv/channels/one/sessions")answer={session_id:"live-9",channel:channels[0]};
    else if(k==="/dvr/reminders"||k==="/dvr/rules")answer=[];
    else if(k==="/dvr/overview")answer={version:1,availability:"complete",active:[],counts:{},active_total:0};
    else if(k==="/dvr/schedule"||k==="/dvr/recordings")answer={rows:[]};
    else if(k==="/dvr/status")answer={enabled:false};
    else if(k==="/activity")answer={streams:0,scanning:0};
    return route.fulfill({contentType:"application/json",body:JSON.stringify(answer)});
  });
  try{
    await page.goto("http://live.test/#/live-tv");
    await page.waitForFunction(()=>typeof LIVE_TV!=="undefined"&&LIVE_TV.guide&&LIVE_TV.channels.length);
    await page.evaluate(()=>liveTvSelect("one"));
    await page.waitForFunction(()=>LIVE_TV_LEASE.current&&LIVE_TV_LEASE.current.session_id==="live-9");
    await page.evaluate(async()=>{const v=document.getElementById("live-tv-video");v.src="/fixture.mp4";v.muted=true;await v.play().catch(()=>{});
      LIVE_TV.status={state:"active",encoder:"libx264",signal:{quality_percent:88},
        sent_stream:{session:{kind:"live_tv",id:"live-9"},packaging:{value:"hls",basis:"planned"}}};});
    await page.waitForFunction(()=>document.getElementById("live-tv-video").currentTime>0.5);
    await page.evaluate(()=>openLiveTvStats());
    await page.waitForFunction(()=>PI_LIVE.open);
    const where=()=>page.evaluate(()=>{const panel=document.getElementById("live-tv-stats"),r=panel.getBoundingClientRect();
      const at=document.elementFromPoint(r.left+r.width/2,r.top+40);
      return {parent:panel.parentElement===document.body?"body":panel.parentElement===liveTvHost()?"host":panel.parentElement?.id||"?",
        fullscreen:document.fullscreenElement===liveTvHost(),insideFullscreen:!!document.fullscreenElement&&document.fullscreenElement.contains(panel),
        form:PI_LIVE.form,visible:r.width>0&&r.height>0&&!!at&&panel.contains(at),mode:liveTvHost().dataset.mode};});
    const slot=await where();
    assert.deepEqual([slot.parent,slot.visible],["body",true]);
    // Over the page the panel is a modal sheet; the viewer reaches fullscreen
    // with the pointer (a click gives the page the activation it needs).
    assert.equal(await page.evaluate(()=>document.getElementById("live-tv-stats").getAttribute("aria-modal")),"true");
    await page.mouse.click(8,8);
    // Focus is now on the page, and the sheet still owns its keys.
    // A stylesheet, not an inline style: the 1 s refresh drops unknown attributes.
    await page.addStyleTag({content:"#live-tv-stats .pi-body{max-height:120px}"});
    await page.evaluate(()=>{playbackInfoGo(PI_LIVE,"diagnostics");document.activeElement.blur();});
    assert.equal(await page.evaluate(()=>document.getElementById("live-tv-stats").contains(document.activeElement)),false);
    await page.keyboard.press("End");
    const sheet=await page.evaluate(()=>{const b=document.querySelector("#live-tv-stats .pi-body");return {top:b.scrollTop,end:b.scrollHeight-b.clientHeight,behind:scrollY};});
    assert.ok(sheet.end>1&&sheet.top>=sheet.end-1&&sheet.behind===0,`End reads the sheet, not the page behind (${JSON.stringify(sheet)})`);
    await page.evaluate(()=>{document.querySelector("#live-tv-stats .pi-body").scrollTop=0;});
    assert.deepEqual(await remoteState(page),reading);
    // Meridian's navigation, which a phone may drive, does not open over it.
    await page.evaluate(()=>meridianOpenPanel(document.getElementById("main")));
    assert.equal(await page.locator(".md-panel").count(),0,"navigation stays closed under an open panel");
    assert.deepEqual(await remoteState(page),reading);
    await readsFromPhone(page,"#live-tv-stats");
    await page.evaluate(()=>document.activeElement.blur());
    // Modified keys stay the browser's, and a dialog on top keeps its own.
    await page.keyboard.press("Alt+ArrowUp");
    assert.equal(await page.evaluate(()=>document.getElementById("live-tv-stats").contains(document.activeElement)),false);
    await page.evaluate(()=>{const d=document.createElement("dialog");d.id="over";d.innerHTML="<button>One</button><button>Two</button>";document.body.append(d);d.showModal();});
    await page.keyboard.press("Tab");
    assert.equal(await page.evaluate(()=>document.activeElement.textContent),"Two","Tab walks the dialog above the sheet");
    await page.keyboard.press("Escape");
    assert.deepEqual(await page.evaluate(()=>[document.getElementById("over").open,PI_LIVE.open]),[false,true],"Escape closes the dialog, not the sheet");
    await page.evaluate(()=>{document.getElementById("over").remove();document.activeElement.blur();});
    await page.keyboard.press("Escape");
    await page.waitForFunction(()=>!PI_LIVE.open);
    await page.evaluate(()=>openLiveTvStats());
    await page.waitForFunction(()=>PI_LIVE.open);
    await page.mouse.click(8,8);
    await page.evaluate(()=>fullscreenLiveTv());
    await page.waitForFunction(()=>document.fullscreenElement===liveTvHost()&&liveTvHost().dataset.mode==="full");
    await page.waitForTimeout(250);
    const full=await where();
    assert.deepEqual([full.fullscreen,full.insideFullscreen,full.visible,full.form],[true,true,true,"dock"],JSON.stringify(full));
    assert.equal(await page.evaluate(()=>PI_LIVE.open),true);
    await shot(page,"live-tv-fullscreen-panel");
    // The same reading keys as the file player's panel.
    await page.evaluate(()=>playbackInfoGo(PI_LIVE,"diagnostics"));
    const liveTop=()=>page.evaluate(()=>{const b=document.querySelector("#live-tv-stats .pi-body");return {top:b.scrollTop,end:b.scrollHeight-b.clientHeight};});
    assert.ok((await liveTop()).end>1);
    await page.keyboard.press("PageDown");
    assert.ok((await liveTop()).top>0,"Page Down scrolls the Live TV panel");
    await page.keyboard.press("PageUp");
    assert.equal((await liveTop()).top,0);
    for(let i=0;i<6;i++)await page.keyboard.press("ArrowDown");
    assert.ok((await liveTop()).top>0,"Down reads on in the Live TV panel");
    await page.evaluate(()=>{document.querySelector("#live-tv-stats .pi-body").scrollTop=0;});
    await readsFromPhone(page,"#live-tv-stats");
    assert.equal(await fromPhone(page,{type:"back"}),"applied");
    assert.deepEqual(await page.evaluate(()=>[PI_LIVE.open,!!document.fullscreenElement]),[false,true],"Back closes the panel, not the picture");
    await page.evaluate(()=>openLiveTvStats());
    await page.waitForFunction(()=>PI_LIVE.open);
    // Docked beside the fullscreen picture the panel is not modal: with focus
    // outside it, M mutes as it does without the panel.
    await page.evaluate(()=>{document.activeElement?.blur();const v=document.getElementById("live-tv-video");v.muted=false;});
    await page.keyboard.press("m");
    assert.equal(await page.evaluate(()=>document.getElementById("live-tv-video").muted),true,"M reaches Live TV beside the docked panel");
    await page.evaluate(()=>document.exitFullscreen());
    await page.waitForFunction(()=>!document.fullscreenElement&&liveTvHost().dataset.mode==="slot");
    const back=await where();
    assert.deepEqual([back.parent,back.visible],["body",true],JSON.stringify(back));
    // Leaving the route docks the picture; the panel goes with it.
    await page.evaluate(()=>{location.hash="#/";});
    await page.waitForFunction(()=>liveTvHost().dataset.mode==="dock");
    const docked=await where();
    assert.equal(docked.parent,"body");
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test("the pinned strip keeps the complete picture and buffer beside both buttons at narrow widths",async()=>{
  const {browser,page}=await openPlayer({width:390,height:810});
  try{
    await page.evaluate(()=>{playerActivity();document.getElementById("statsbtn").click();});
    await page.locator('#statsov [data-pi-action="pin"]').click();
    for(const width of [320,360,390,430,561,701,800,1024]){
      await page.setViewportSize({width,height:810});
      // Wider letters stand in for a platform whose system font is wider
      // than this host's: the fit must not depend on one font's metrics.
      for(const spacing of ["","1.5px"]){
        const fit=await page.evaluate(spacing=>{
          const strip=document.getElementById("pistrip");
          strip.style.letterSpacing=spacing;
          strip.innerHTML=playbackInfoStripHtml({strip:[
            {id:"method",strong:"Direct Stream",glyph:"swap",role:"info"},
            {id:"picture",text:"3840×2160",range:"Dolby Vision 8.1"},
            {id:"buffer",label:"Buffer",strong:"119.8 s"},
            {id:"audio",text:"English · Dolby TrueHD 7.1",optional:true},
            {id:"rate",text:"110.4 Mbps",optional:true}]});
          const items=strip.querySelector(".pi-strip-items");
          return {overflow:items.scrollWidth-items.clientWidth,
            visible:[...items.children].slice(0,3).every(el=>el.offsetWidth>0),
            complete:[...items.children].slice(1,3).every(el=>el.scrollWidth<=el.clientWidth),
            targets:[...strip.querySelectorAll("button")].filter(el=>el.offsetWidth>=44&&el.offsetHeight>=44).length};
        },spacing);
        assert.deepEqual(fit,{overflow:0,visible:true,complete:true,targets:2},
          `strip at ${width}px${spacing?` with letters ${spacing} wider`:""}`);
      }
    }
  }finally{await browser.close();}
});
