"use strict";
// AC-3 of the Activity redesign, in the full shipped shell and a real browser:
// a refresh changes numbers, never the view. Everything starts closed; what the
// operator opens, selects, types, focuses and scrolls survives data refreshes
// (in which numbers change and new rows appear) and switching between tabs, and
// a reload closes everything again. API answers come from activity-fixture.cjs.
// PLAYWRIGHT_MODULE / PLAYWRIGHT_CHROMIUM point at an existing installation.
const {test}=require("node:test"),assert=require("node:assert/strict");
const {busyCluster,launchChromium,routeShell,NODE_IDS}=require("./activity-fixture.cjs");

const WATCH=`watch:${NODE_IDS.atlas}:sess-meridian`,JOB="job:job-nightferry",START="start:st-tin",NODE=`node:${NODE_IDS.birch}`;
const det=key=>`[data-key="det:${key}"]`,row=key=>`[data-open-key="${key}"]`;

// waitForFunction with a short timeout and the page's view state in the error.
async function waitFor(page,label,fn,arg){
  try{await page.waitForFunction(fn,arg,{timeout:8000});}
  catch(e){
    const seen=await page.evaluate(()=>typeof ACTIVITY_UI==="undefined"?null:({tab:ACTIVITY_UI.tab,open:[...ACTIVITY_UI.open],q:ACTIVITY_UI.work.q,workKey:ACTIVITY_DATA.workKey,
      ticks:[ACTIVITY_DATA.detail?.fixture_tick,ACTIVITY_DATA.overview?.fixture_tick,ACTIVITY_DATA.work?.fixture_tick,ACTIVITY_DATA.starts?.fixture_tick],
      errors:[ACTIVITY_DATA.detailError,ACTIVITY_DATA.workError,ACTIVITY_DATA.startsError],cluster:!!ACTIVITY_CLUSTER.status})).catch(()=>null);
    throw new Error(`${label}: ${e.message.split("\n")[0]} · ${JSON.stringify(seen)}`);
  }
}
async function setup(browser){
  const server=busyCluster({arrive:{viewer:1,job:3,start:5}});
  const page=await browser.newPage({viewport:{width:1440,height:1000},reducedMotion:"reduce"}),errors=[];
  page.on("pageerror",e=>errors.push(e.message));
  await routeShell(page,server);
  await page.goto("http://activity.test/#/activity");
  await loaded(page);
  return {server,page,errors};
}
async function loaded(page){
  await waitFor(page,"page loaded",()=>typeof ACTIVITY_DATA!=="undefined"&&ACTIVITY_DATA.detail&&ACTIVITY_DATA.overview&&document.querySelector("[data-open-key]"));
}
// One data refresh with changed data: advance the fixture, poll as the 3 s timer
// does, and wait until every source the visible tab reads carries the new tick
// (a timer poll already in flight is simply waited out).
async function refresh(page,server){
  const tick=++server.tick;
  await page.evaluate(async()=>{ACTIVITY_DATA.workAt=0;ACTIVITY_DATA.startsAt=0;await activityPoll(PAGE_RENDER_GENERATION,false);});
  await page.waitForFunction(t=>ACTIVITY_DATA.detail?.fixture_tick===t&&ACTIVITY_DATA.overview?.fixture_tick===t
    &&(ACTIVITY_UI.tab!=="work"||ACTIVITY_DATA.work?.fixture_tick===t)&&(ACTIVITY_UI.tab!=="starts"||ACTIVITY_DATA.starts?.fixture_tick===t),tick,{timeout:8000}).catch(async e=>{
    const seen=await page.evaluate(()=>({tab:ACTIVITY_UI.tab,detail:ACTIVITY_DATA.detail?.fixture_tick,overview:ACTIVITY_DATA.overview?.fixture_tick,work:ACTIVITY_DATA.work?.fixture_tick,workError:ACTIVITY_DATA.workError,starts:ACTIVITY_DATA.starts?.fixture_tick}));
    throw new Error(`refresh to tick ${tick} did not arrive: ${JSON.stringify(seen)} (${e.message})`);
  });
}
async function tab(page,id){
  await page.locator(`[data-key="tab:${id}"]`).click();
  await waitFor(page,`tab ${id}`,id=>ACTIVITY_UI.tab===id&&document.querySelector(`[data-key="body:${id}"]`)
    &&(id!=="work"||ACTIVITY_DATA.work)&&(id!=="starts"||ACTIVITY_DATA.starts)&&(id!=="nodes"||ACTIVITY_CLUSTER.status),id);
  await page.mouse.move(2,2); // keep the pointer out of the lists so they don't hold
}
async function open(page,key,where=".t"){
  await page.locator(`${row(key)} ${where}`).first().click();
  await page.mouse.move(2,2);
  await waitFor(page,`open ${key}`,sel=>{const d=document.querySelector(sel);return d&&!d.hidden&&d.textContent.trim().length>0;},det(key));
  // Mark the live element: a rebuilt detail would lose the property.
  await page.locator(det(key)).evaluate((el,key)=>{el.__ac3=key;},key);
}
async function assertOpen(page,key,sameElement){
  const state=await page.locator(det(key)).evaluate(el=>({hidden:el.hidden,marked:el.__ac3||null,text:el.textContent.trim().length}));
  assert.equal(state.hidden,false,`${key} is still open`);
  assert.ok(state.text>0,`${key} detail has content`);
  if(sameElement)assert.equal(state.marked,key,`${key} detail is the same DOM element`);
  assert.equal(await page.locator(`${row(key)} button.chev`).first().getAttribute("aria-expanded"),"true",`${key} chevron says open`);
}
async function assertAllCollapsed(page,label){
  const open=await page.evaluate(()=>({
    details:[...document.querySelectorAll('#activity-root [data-key^="det:"]')].filter(d=>!d.hidden).map(d=>d.dataset.key),
    chevrons:[...document.querySelectorAll('#activity-root button.chev[aria-expanded="true"]')].length,
    store:[...ACTIVITY_UI.open],rows:document.querySelectorAll("#activity-root [data-open-key]").length}));
  assert.ok(open.rows>0,`${label}: rows are painted`);
  assert.deepEqual(open.details,[],`${label}: no detail is open`);
  assert.equal(open.chevrons,0,`${label}: no chevron says open`);
  assert.deepEqual(open.store,[],`${label}: nothing is open in the view store`);
}

test("AC-3: what the operator opened, selected, typed and scrolled survives refreshes and tab switches; a reload closes it",async()=>{
  const browser=await launchChromium();
  try{
    const {server,page,errors}=await setup(browser);

    // A fresh load: every row closed, on every tab.
    await assertAllCollapsed(page,"fresh Now");
    for(const id of ["work","starts","nodes","now"]){await tab(page,id);await assertAllCollapsed(page,`fresh ${id}`);}

    // Now: open a viewer, scroll the page, refresh twice (numbers change, a viewer arrives).
    await open(page,WATCH);
    await page.evaluate(()=>window.scrollTo(0,500));
    const nowY=await page.evaluate(()=>scrollY);
    assert.ok(nowY>=400,"the Now page scrolled");
    const position=()=>page.locator(`${row(WATCH)} .act-meters`).textContent();
    const before=await position();
    await refresh(page,server);
    await refresh(page,server);
    assert.notEqual(await position(),before,"the viewer's numbers changed");
    assert.equal(await page.locator('[data-open-key^="watch:"][data-open-key$=":sess-copper"]').count(),1,"a new viewer appeared");
    await assertOpen(page,WATCH,true);
    assert.equal(await page.evaluate(()=>scrollY),nowY,"the Now scroll position is kept");

    // Work: open a job, tick another, type a search and keep focus there.
    await tab(page,"work");
    await open(page,JOB);
    await page.locator(`${row("job:job-tin")} input[type=checkbox]`).check();
    await page.mouse.move(2,2);
    const search=page.locator('#activity-root input[type=search][placeholder^="Search title"]');
    await search.click();await search.pressSequentially("n");
    await waitFor(page,"search applied",()=>ACTIVITY_UI.work.q==="n"&&ACTIVITY_DATA.work&&new URLSearchParams(ACTIVITY_DATA.workKey).get("q")==="n");
    await search.evaluate(el=>{el.__ac3="search";});
    await page.evaluate(()=>window.scrollTo(0,300));
    // Scrolling slides the job table under the pointer left on the search box,
    // and a list holds while the pointer is in it; move it out, as open() does.
    await page.mouse.move(2,2);
    const workY=await page.evaluate(()=>scrollY);
    assert.ok(workY>=250,"the Work page scrolled");
    const rowsBefore=await page.locator('#activity-root tr[data-open-key^="job:"]').count();
    await refresh(page,server);
    await refresh(page,server);
    assert.equal(await page.locator(row("job:job-nova")).count(),1,`a new job appeared: ${JSON.stringify(await page.evaluate(()=>({frozen:[...ACTIVITY_UI.frozen.keys()],marker:document.querySelector(".activity-new")?.textContent||null,jobs:ACTIVITY_DATA.work.jobs.map(j=>j.id),q:ACTIVITY_UI.work.q,active:document.activeElement?.outerHTML.slice(0,80)})))}`);
    assert.equal(await page.locator('#activity-root tr[data-open-key^="job:"]').count(),rowsBefore+1);
    await assertOpen(page,JOB,true);
    assert.equal(await page.locator(`${row("job:job-tin")} input[type=checkbox]`).isChecked(),true,"the selection is kept");
    assert.match(await page.locator('[data-key="bulk"]').textContent(),/1 selected/);
    assert.deepEqual(await page.evaluate(()=>({mark:document.activeElement&&document.activeElement.__ac3,value:document.activeElement&&document.activeElement.value})),{mark:"search",value:"n"},"the search keeps focus and value");
    assert.equal(await page.evaluate(()=>scrollY),workY,"the Work scroll position is kept");

    // Starts: open a start, refresh (a new start arrives at the top).
    await tab(page,"starts");
    // Holding a list while the pointer is in it keeps its rows where they are;
    // it must never hide them.
    const startRows=await page.locator('#activity-root tr[data-open-key^="start:"]').count();
    await page.locator(`${row(START)} td:nth-child(2)`).hover();
    await page.evaluate(()=>activityRepaint());
    assert.equal(await page.locator('#activity-root tr[data-open-key^="start:"]').count(),startRows,"hovering the Starts table keeps its rows");
    await open(page,START,"td:nth-child(2)");
    await refresh(page,server);
    await refresh(page,server);
    assert.equal(await page.locator(row("start:st-copper-mia")).count(),1,"a new start appeared");
    await assertOpen(page,START,true);

    // Nodes: open a node, refresh.
    await tab(page,"nodes");
    await open(page,NODE,"td:first-child b");
    await refresh(page,server);
    await refresh(page,server);
    await assertOpen(page,NODE,true);

    // Back and forth through the tabs: everything opened is still open.
    for(const id of ["now","work","starts","nodes","work","now"]){
      await tab(page,id);
      if(id==="now")await assertOpen(page,WATCH,false);
      if(id==="work"){
        await assertOpen(page,JOB,false);
        assert.equal(await page.locator(`${row("job:job-tin")} input[type=checkbox]`).isChecked(),true,"the selection survives tab switches");
        assert.equal(await search.inputValue(),"n","the search survives tab switches");
      }
      if(id==="starts")await assertOpen(page,START,false);
      if(id==="nodes")await assertOpen(page,NODE,false);
    }
    await page.locator(det(WATCH)).evaluate((el,key)=>{el.__ac3=key;},WATCH);
    await refresh(page,server);
    await assertOpen(page,WATCH,true);

    // A reload starts closed again, on every tab.
    await page.reload();await loaded(page);
    await assertAllCollapsed(page,"reloaded Now");
    for(const id of ["work","starts","nodes"]){
      await tab(page,id);await assertAllCollapsed(page,`reloaded ${id}`);
      if(id==="work"){
        assert.equal(await page.locator('#activity-root input[type=checkbox]:checked').count(),0,"no selection after reload");
        assert.equal(await search.inputValue(),"","no search after reload");
      }
    }

    assert.deepEqual(errors,[],"no page errors");
    assert.deepEqual(server.unknown,[],"every API read was answered by the fixture");
    await page.close();
  }finally{await browser.close();}
});

// activityMorph keeps a table's element when an optional keyed sibling above it
// (the "N new" marker, the bulk bar) and its surrounding whitespace come or go,
// so a held list is never rebuilt under the pointer or focus.
test("a marker or bulk bar coming or going above a table never replaces the table",async()=>{
  const browser=await launchChromium();
  try{
    const {page,errors}=await setup(browser);
    const kept=await page.evaluate(()=>{
      const marker=n=>n?`<button class="activity-new" data-key="new:x">${n} new</button>`:"";
      const bulk=on=>on?'<div class="act-bulk" data-key="bulk">1 selected</div>':"";
      const table='<table><tbody><tr data-key="r1"><td><input type="checkbox"></td></tr></tbody></table>';
      // Work puts the marker flush against the table; Starts puts whitespace around it.
      const shapes={
        work:(s)=>`<div class="t">bar</div>${bulk(s.bulk)}${marker(s.fresh)}${table}<div class="f">foot</div>`,
        starts:(s)=>`<div class="t">bar</div>\n  ${marker(s.fresh)}\n  ${table}<div class="f">foot</div>`,
      };
      const steps=[{fresh:0,bulk:false},{fresh:1,bulk:false},{fresh:2,bulk:true},{fresh:0,bulk:true},{fresh:1,bulk:false},{fresh:0,bulk:false}];
      const out={};
      for(const [name,shape] of Object.entries(shapes)){
        const host=document.createElement("div");document.body.appendChild(host);
        host.innerHTML=shape(steps[0]);
        const first=host.querySelector("table"),box=host.querySelector("input");
        out[name]=steps.slice(1).map(s=>{
          const t=document.createElement("div");t.innerHTML=shape(s);activityMorphChildren(host,t);
          return {table:host.querySelector("table")===first,box:host.querySelector("input")===box,
            markers:host.querySelectorAll(".activity-new").length,bulks:host.querySelectorAll(".act-bulk").length,
            text:host.textContent.replace(/\s+/g," ").trim()};
        });
        host.remove();
      }
      return out;
    });
    for(const [name,results] of Object.entries(kept))results.forEach((r,i)=>{
      assert.equal(r.table,true,`${name} step ${i+1}: the table element is kept`);
      assert.equal(r.box,true,`${name} step ${i+1}: the checkbox element is kept`);
      assert.ok(r.markers<=1&&r.bulks<=1,`${name} step ${i+1}: no duplicated marker or bulk bar`);
      assert.match(r.text,/^bar.*foot$/,`${name} step ${i+1}: header and footer intact`);
    });
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test("a cause's Show filters Work by its code as a chip that refreshes keep, and Drain changes the group's state",async()=>{
  const browser=await launchChromium();
  try{
    const {server,page,errors}=await setup(browser);
    await tab(page,"work");
    await page.locator('[data-key="g:analysis"]').click();
    await waitFor(page,"analysis group",()=>ACTIVITY_UI.work.group==="analysis"&&document.querySelector('[data-key="lane:causes"]'));
    await page.locator('[data-key="cause:source_unavailable"] button',{hasText:"Show"}).first().click();
    const chip='[data-key="chip:cause"]';
    await waitFor(page,"cause chip",sel=>!!document.querySelector(sel)&&ACTIVITY_DATA.workKey&&ACTIVITY_DATA.workKey.includes("error_code=source_unavailable"),chip);
    assert.ok(server.requests.some(r=>/GET \/cluster\/jobs\?.*error_code=source_unavailable/.test(r)),"the server filters by the code");
    const rows=async()=>page.evaluate(()=>[...document.querySelectorAll("#activity-root tr[data-row-key]")].map(r=>r.dataset.rowKey));
    assert.deepEqual(await rows(),["job-copper"]);
    await refresh(page,server);
    assert.equal(await page.locator(chip).count(),1,"the chip survives a refresh");
    assert.deepEqual(await rows(),["job-copper"]);
    await page.locator(`${chip} button`).click();
    await waitFor(page,"chip removed",sel=>!document.querySelector(sel)&&!ACTIVITY_UI.work.cause,chip);
    // Drain: the server's switch is sent, and the next read shows it pressed.
    await page.locator('[data-key="lane:analysis"] .act-seg button',{hasText:"Drain"}).click();
    await waitFor(page,"draining",()=>ACTIVITY_DATA.overview.groups.find(g=>g.id==="analysis").state==="draining"
      &&document.querySelector('[data-key="lane:analysis"] .act-seg button[aria-pressed="true"]')?.textContent==="Drain");
    assert.deepEqual(server.bodies.filter(b=>b.path==="/cluster/jobs/drain").map(b=>b.body),[{group:"analysis",draining:true}]);
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});
