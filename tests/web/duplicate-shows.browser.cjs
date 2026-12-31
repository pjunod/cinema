"use strict";
// Settings › Libraries › Find duplicates, in the shipped shell. The daemon is
// a fixture: this checks what an administrator sees and what gets sent.
// PLAYWRIGHT_MODULE points at an existing installation when supplied.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright");
const {test,before,after}=require("node:test"),assert=require("node:assert/strict");
const fs=require("node:fs"),path=require("node:path");
const root=path.resolve(__dirname,"../../crates/plurxd/src/web");
const BIG="3709357290608609363";
const show=(id,title,folder,extra={})=>({id,title,year:null,tmdb_id:null,imdb_id:null,folders:[folder],episodes:3,files:4,...extra});
const ready={reason:"folder",show_ids:[BIG,"41"],status:"ready",blockers:[],
  shows:[show(BIG,"The Show","/tv/The Show",{year:2019}),show("41","Show <b>Alias</b>","/tv/The Show",{episodes:1,files:1})]};
const blocked={reason:"provider",show_ids:["50","51"],status:"blocked",
  blockers:[{code:"mixed_source_directories",detail:"raw",count:1},{code:"brand_new_code",detail:"server words",count:2}],
  shows:[show("50","Twin","/tv/Twin"),show("51","Twin","/tv/Twin copy")]};
const plan={plan_id:"plan-1",fingerprint:"f".repeat(64),status:"ready",survivor_show_id:BIG,blockers:[],
  expected_after_counts:{shows:1,episodes:4,files:5}};
let browser;
before(async()=>{browser=await chromium.launch({headless:true});});
after(async()=>{await browser.close();});

async function open(reply,{width=1280}={}){
  const page=await browser.newPage({viewport:{width,height:900},reducedMotion:"reduce"}),errors=[],sent=[];
  page.on("pageerror",e=>errors.push(e.message));
  await page.addInitScript(()=>{localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_theme","noirr");});
  await page.route("**/*",async route=>{
    const request=route.request(),url=new URL(request.url()),p=url.pathname;
    if(url.hostname!=="library.test")return route.abort();
    if(p==="/"||p.startsWith("/assets/")){
      const file=path.join(root,p==="/"?"index.html":p.slice(8));
      return fs.existsSync(file)?route.fulfill({contentType:p==="/"?"text/html":p.endsWith(".css")?"text/css":"text/javascript",body:fs.readFileSync(file)}):route.fulfill({status:404,body:""});
    }
    const key=p.replace("/api/v1","");let status=200,data={};
    if(key==="/server")data={name:"Cinema",setup_required:false};
    else if(key==="/me")data={id:1,username:"admin",is_admin:true};
    else if(key==="/libraries")data=[{id:7,name:"TV",kind:"shows",paths:["/tv"]}];
    else if(key==="/libraries/7/items")data={items:[],total:0};
    else if(key.includes("/identity-repairs/")){
      const call={method:request.method(),path:key+url.search,body:request.postDataJSON()};
      sent.push(call);
      [status,data]=await reply(call,sent);
      if(!status)return route.abort();
    }
    return route.fulfill({status,contentType:"application/json",body:JSON.stringify(data)});
  });
  // Not Home: its phone-pairing button races the empty fixture shell.
  await page.goto("http://library.test/#/library/7");
  await page.waitForFunction(()=>LIB_VIEW&&LIB_VIEW.done);
  await page.evaluate(big=>{
    SETTINGS_DATA=/** @type {any} */({libs:[{id:7,id_text:big,name:"TV",kind:"shows",paths:["/tv"]}]});
    const host=document.createElement("table");
    host.innerHTML=libRow({id:7,id_text:big,name:"TV",kind:"shows",paths:["/tv"]},{},{})
      +libRow({id:8,name:"Films",kind:"movies",paths:[]},{},{});
    document.body.append(host);
    /** @type {any} */(window).openers=[...host.querySelectorAll("button")].filter(b=>b.textContent==="Find duplicates");
    /** @type {any} */(window).openers[0].click();
  },BIG);
  return {page,errors,sent,dialog:page.locator("#duplicate-shows")};
}
function snapshot(page,name){
  if(!process.env.LIBRARY_SCREENSHOTS)return;
  return page.screenshot({path:path.join(process.env.LIBRARY_SCREENSHOTS,`${name}.png`)});
}
const listing=groups=>[200,{groups,total:groups.length,next:null}];

test("only a Shows library offers the finder, and a reviewed group is combined by its exact plan",async()=>{
  const {page,errors,sent,dialog}=await open(call=>
    call.path.includes("/duplicates")?listing([ready,blocked])
      :call.path.endsWith("/preview")?[200,plan]:[200,{...plan,status:"applied"}]);
  assert.equal(await page.evaluate(()=>/** @type {any} */(window).openers.length),1);
  const groups=dialog.locator(".dup-group");
  await groups.nth(1).waitFor();
  await snapshot(page,"list");
  assert.match(await groups.nth(0).textContent(),/The Show \(2019\).*3 episodes · 4 files.*Show <b>Alias<\/b>.*1 episode · 1 file/s);
  const why=await groups.nth(1).textContent();
  assert.match(why,/not all in one series folder/);
  assert.match(why,/server words/,"an unknown reason keeps the server's sentence");
  assert.equal(await dialog.getByRole("button",{name:"Combine"}).count(),0,"nothing combines before a review");

  await groups.nth(0).getByRole("button",{name:"Review"}).click();
  const combine=groups.nth(0).getByRole("button",{name:"Combine"});
  await combine.waitFor();
  await snapshot(page,"review");
  assert.match(await groups.nth(0).textContent(),/Keep The Show \(2019\)\s+with 4 episodes and 5 files.*Remove 1 entry: Show <b>Alias<\/b>.*watch progress is kept/s);
  assert.ok(await groups.nth(0).evaluate(el=>el.contains(document.activeElement)),"the keyboard stays in the group");
  await combine.click();
  await groups.nth(0).getByText("Combined.").waitFor();
  assert.deepEqual(sent.slice(1),[
    {method:"POST",path:`/libraries/${BIG}/identity-repairs/preview`,body:{show_ids:[BIG,"41"]}},
    {method:"POST",path:`/libraries/${BIG}/identity-repairs/plan-1/apply`,body:{fingerprint:plan.fingerprint}},
  ]);
  assert.equal(await groups.nth(0).getByRole("button").count(),0);
  assert.deepEqual(errors,[]);
  await page.close();
});

test("a group that changed since it was listed shows why instead of a Combine button",async()=>{
  const {page,dialog}=await open(call=>call.path.includes("/duplicates")?listing([ready])
    :[200,{...plan,status:"blocked",blockers:[{code:"conflicting_watch_history",detail:"raw"}]}]);
  await dialog.getByRole("button",{name:"Review"}).click();
  await dialog.getByText("Combining would lose one of them").waitFor();
  assert.equal(await dialog.getByRole("button",{name:"Combine"}).count(),0);
  await page.close();
});

test("a busy library keeps the plan, a stale one needs a new review",async()=>{
  const answers=[[409,{code:"repair_busy",message:"the library scan lease is held by other work"}],
    [409,{code:"repair_stale",message:"catalogue state changed after preview"}]];
  const {page,dialog}=await open(call=>call.path.includes("/duplicates")?listing([ready])
    :call.path.endsWith("/preview")?[200,plan]:answers.shift());
  await dialog.getByRole("button",{name:"Review"}).click();
  await dialog.getByRole("button",{name:"Combine"}).click();
  await dialog.getByText("scan lease is held").waitFor();
  await dialog.getByRole("button",{name:"Combine"}).click();
  await dialog.getByText("catalogue state changed").waitFor();
  assert.equal(await dialog.getByRole("button",{name:"Combine"}).count(),0);
  assert.equal(await dialog.getByRole("button",{name:"Review"}).count(),1);
  await page.close();
});

test("an unanswered Combine is checked, never repeated blindly",async()=>{
  const {page,dialog,sent}=await open(call=>call.path.includes("/duplicates")?listing([ready])
    :call.path.endsWith("/preview")?[200,plan]
    :call.method==="POST"?[0]:[200,{...plan,status:"applied"}]);
  await dialog.getByRole("button",{name:"Review"}).click();
  await dialog.getByRole("button",{name:"Combine"}).click();
  await dialog.getByRole("button",{name:"Check result"}).click();
  await dialog.getByText("Combined.").waitFor();
  assert.equal(sent.filter(call=>call.path.endsWith("/apply")).length,1);
  await page.close();
});

test("an uncertain result and a combined neighbour both lead back to a fresh list",async()=>{
  const wider={...blocked,show_ids:[BIG,"41","60"]};
  const answers=["outcome_unknown","applied"];
  let lists=0;
  const {page,dialog}=await open(call=>call.path.includes("/duplicates")?(lists++,listing([ready,wider]))
    :call.path.endsWith("/preview")?[200,plan]
    :call.method==="POST"?[503,{code:"repair_outcome_unknown",message:"the apply result is uncertain"}]
    :[200,{...plan,status:answers.shift()}]);
  const first=dialog.locator(".dup-group").nth(0),second=dialog.locator(".dup-group").nth(1);
  const combine=async()=>{
    await first.getByRole("button",{name:"Review"}).click();
    await first.getByRole("button",{name:"Combine"}).click();
    await first.getByRole("button",{name:"Check result"}).click();
  };
  await combine();
  await first.getByText("if the group is gone, it was").waitFor();
  assert.equal(await first.getByRole("button",{name:"Check result"}).count(),0,"no endless checking");
  await dialog.getByRole("button",{name:"Refresh list"}).click();
  await first.getByText("Can't tell").waitFor({state:"detached"});
  await combine();
  await second.getByText("Part of this group was just combined").waitFor();
  assert.equal(await second.getByRole("button").count(),0);
  assert.equal(lists,2);
  await page.close();
});

test("pages follow the server's cursor, a failed page can be retried, and a phone fits it",async()=>{
  const pages=[[200,{groups:[ready],total:2,next:"folder:41,99"}],[500,{error:"store is unavailable"}],[200,{groups:[blocked],total:2,next:null}]];
  const {page,dialog,sent}=await open(()=>pages.shift(),{width:375});
  const more=dialog.getByRole("button",{name:"Show more"});
  await more.click();
  await dialog.getByText("store is unavailable").waitFor();
  await more.click();
  await dialog.locator(".dup-group").nth(1).waitFor();
  assert.equal(await more.isVisible(),false);
  assert.ok(sent[2].path.endsWith("/duplicates?after=folder%3A41%2C99"),sent[2].path);
  assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth),"no sideways scrolling");
  await snapshot(page,"phone");
  await page.close();
});

test("an empty library says so",async()=>{
  const {page,dialog}=await open(()=>listing([]));
  await dialog.getByText("No duplicate shows found.").waitFor();
  await page.close();
});
