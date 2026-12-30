"use strict";
// Screenshots the approved Activity renderings (docs/mockups/activity-redesign.html)
// beside the shipped Activity page driven by tests/web/activity-fixture.cjs, one
// pair per view at the same viewport, plus a side-by-side composite.
//
//   node tests/web/activity-screens.cjs <output-dir>
//
// Writes NN-<view>-rendering.png, NN-<view>-built.png and NN-<view>-compare.png,
// and console.json with every page error, console error and unanswered API path
// seen while the built views painted. Not a test: it asserts nothing.
const fs=require("node:fs"),path=require("node:path");
const {busyCluster,standaloneIdle,launchChromium,routeShell,NODE_IDS}=require("./activity-fixture.cjs");

const MOCKUP=path.resolve(__dirname,"../../docs/mockups/activity-redesign.html");
const DESKTOP={width:1440,height:1000},PHONE={width:390,height:844};
const VIEWS=[
  {n:"01",id:"now",viewport:DESKTOP,server:busyCluster,tab:"now"},
  {n:"02",id:"work",viewport:DESKTOP,server:busyCluster,tab:"work",open:["job:job-nightferry","job:job-scan-4k"],select:["job-nightferry","job-tin"]},
  {n:"03",id:"analysis",viewport:DESKTOP,server:busyCluster,tab:"work",group:"analysis",open:["job:job-copper"]},
  {n:"04",id:"starts",viewport:DESKTOP,server:busyCluster,tab:"starts",open:["start:st-meridian","start:st-tin"]},
  {n:"05",id:"nodes",viewport:DESKTOP,server:busyCluster,tab:"nodes",open:[`node:${NODE_IDS.atlas}`,`node:${NODE_IDS.birch}`]},
  {n:"06",id:"solo",viewport:DESKTOP,server:standaloneIdle,tab:"now"},
  {n:"07",id:"phone",viewport:PHONE,server:busyCluster,tab:"now"},
];
// Extra built-only views: the same cluster with cedar not answering.
const EXTRA=[
  {n:"08",id:"now-unanswered",viewport:DESKTOP,server:()=>busyCluster({unanswered:true}),tab:"now"},
  {n:"09",id:"nodes-unanswered",viewport:DESKTOP,server:()=>busyCluster({unanswered:true}),tab:"nodes"},
];

async function rendering(browser,view,file){
  const page=await browser.newPage({viewport:view.viewport,reducedMotion:"reduce"});
  await page.goto("file://"+MOCKUP);
  await page.evaluate(id=>go(id),view.id);
  await page.screenshot({path:file,fullPage:true});
  await page.close();
}

async function built(browser,view,file,log){
  const server=view.server();
  const page=await browser.newPage({viewport:view.viewport,reducedMotion:"reduce"});
  page.on("pageerror",e=>log.push({view:view.id,kind:"pageerror",text:e.message}));
  page.on("console",m=>{if(m.type()==="error")log.push({view:view.id,kind:"console",text:m.text()});});
  await routeShell(page,server);
  await page.goto("http://activity.test/#/activity");
  await page.waitForFunction(()=>typeof ACTIVITY_DATA!=="undefined"&&ACTIVITY_DATA.detail&&ACTIVITY_DATA.overview);
  await page.evaluate(async v=>{
    if(v.group)Object.assign(ACTIVITY_UI.work,{group:v.group,state:"active"});
    for(const key of v.open||[])ACTIVITY_UI.open.add(key);
    for(const id of v.select||[])ACTIVITY_UI.selected.add(id);
    if(v.tab!=="now")activitySetTab(v.tab);else activityRepaint();
    await activityPoll(PAGE_RENDER_GENERATION,true);
  },{tab:view.tab,group:view.group,open:view.open,select:view.select});
  // Settle: the tab's data is in, and every open job detail has loaded.
  await page.waitForFunction(v=>{
    if(v.tab==="work"&&!ACTIVITY_DATA.work)return false;
    if(v.group==="analysis"&&!(ACTIVITY_ANALYSIS.coverage&&ACTIVITY_ANALYSIS.repairs&&ACTIVITY_ANALYSIS.settings))return false;
    if(v.tab==="starts"&&!ACTIVITY_DATA.starts)return false;
    if(v.tab==="nodes"&&!ACTIVITY_CLUSTER.status&&!ACTIVITY_CLUSTER.error&&ACTIVITY_DATA.detail.clustered)return false;
    for(const key of v.open||[])if(key.startsWith("job:")&&!ACTIVITY_DATA.jobDetail.get(key.slice(4))?.detail)return false;
    return true;
  },{tab:view.tab,group:view.group,open:view.open},{timeout:10000}).catch(e=>log.push({view:view.id,kind:"settle",text:e.message}));
  await page.evaluate(()=>{activityRepaint();window.scrollTo(0,0);});
  await page.screenshot({path:file,fullPage:true});
  for(const path of server.unknown)log.push({view:view.id,kind:"unanswered-api",text:path});
  await page.close();
}

async function compare(browser,view,left,right,file){
  const page=await browser.newPage({viewport:{width:view.viewport===PHONE?860:2940,height:1000}});
  const img=f=>`data:image/png;base64,${fs.readFileSync(f).toString("base64")}`;
  const w=view.viewport.width;
  await page.setContent(`<!DOCTYPE html><html><body style="margin:0;background:#222;color:#eee;font:14px system-ui">
    <div style="display:flex;gap:20px;padding:10px;align-items:flex-start">
    <figure style="margin:0;width:${w}px"><figcaption style="padding:4px 0">Rendering · ${view.id}</figcaption><img style="width:${w}px" src="${img(left)}"></figure>
    <figure style="margin:0;width:${w}px"><figcaption style="padding:4px 0">Built · ${view.id}</figcaption><img style="width:${w}px" src="${img(right)}"></figure></div></body></html>`);
  await page.waitForFunction(()=>[...document.images].every(i=>i.complete));
  await page.screenshot({path:file,fullPage:true});
  await page.close();
}

async function main(){
  const out=process.argv[2];
  if(!out){console.error("usage: node tests/web/activity-screens.cjs <output-dir>");process.exit(2);}
  fs.mkdirSync(out,{recursive:true});
  const browser=await launchChromium(),log=[];
  try{
    for(const view of VIEWS){
      const r=path.join(out,`${view.n}-${view.id}-rendering.png`),b=path.join(out,`${view.n}-${view.id}-built.png`);
      await rendering(browser,view,r);
      await built(browser,view,b,log);
      await compare(browser,view,r,b,path.join(out,`${view.n}-${view.id}-compare.png`));
      console.log(`${view.n} ${view.id}: done`);
    }
    for(const view of EXTRA){
      await built(browser,view,path.join(out,`${view.n}-${view.id}-built.png`),log);
      console.log(`${view.n} ${view.id}: done`);
    }
  }finally{await browser.close();}
  fs.writeFileSync(path.join(out,"console.json"),JSON.stringify(log,null,2)+"\n");
  console.log(`${log.length} log entries → ${path.join(out,"console.json")}`);
  for(const l of log)console.log(`  [${l.view}] ${l.kind}: ${l.text}`);
}
main().catch(e=>{console.error(e);process.exit(1);});
