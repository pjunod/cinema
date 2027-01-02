"use strict";
const fs=require("node:fs"),vm=require("node:vm"),assert=require("node:assert/strict"),{test}=require("node:test");
const artworkSource=fs.readFileSync("crates/plurxd/src/web/pages/shared-artwork.js","utf8");
const source=fs.readFileSync("crates/plurxd/src/web/pages/shared-libraries.js","utf8");
const preplaySource=fs.readFileSync("crates/plurxd/src/web/detail/preplay-selection.js","utf8");
const resumeStart=preplaySource.indexOf("function playbackResumeMs(");
const resumeSource=preplaySource.slice(resumeStart,preplaySource.indexOf("\n}",resumeStart)+2);
const detailSources=["detail/helpers.js","detail/dynamic-range.js","detail/track-facts.js","detail/edit.js","core/cards.js","layouts/header.js"].map(path=>fs.readFileSync("crates/plurxd/src/web/"+path,"utf8"));
const hdrLabelSource=fs.readFileSync("crates/plurxd/src/web/player/stats.js","utf8").match(/^function hdrLabel\(.*$/m)[0];
const ref={import_id:"11111111-1111-4111-8111-111111111111",server_id:"22222222-2222-4222-8222-222222222222",catalogue_epoch:"33333333-3333-4333-8333-333333333333",library_id:"9007199254740993",item_id:"9223372036854775807"};
function harness(read,absent=[]){
 const elements=new Map(),requests=[];
 const context=vm.createContext({TextDecoder,Uint8Array,URLSearchParams,URL,AbortController,AUTH_GENERATION:1,PAGE_RENDER_GENERATION:1,TOKEN:"login-a",API:"/api/v1",location:{hash:"#/shared",href:"https://b.test/#/shared"},
  PLAYBACK_FILE_UUID:/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/,HTMLButtonElement:class{},
  esc:v=>String(v).replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll('"',"&quot;"),fmtDur:String,fmtSize:String,langName:String,
  featureVisible:()=>true,
  // The Libraries page's local section has its own test; here there is none.
  api:async(path)=>{if(path==="/home/previews")return {libraries:[]};requests.push(path);const response=await read(path);Object.defineProperty(response,"url",{value:new URL("/api/v1"+path,"https://b.test").href});return response;},layoutChrome(){},setPagePhase(){},
  document:{getElementById(id){if(absent.includes(id))return null;if(!elements.has(id))elements.set(id,{innerHTML:"",dataset:{},value:"",textContent:"",hidden:false,more:null,querySelector(){return this.more;},querySelectorAll(){return [];},insertAdjacentHTML(where,html){this.innerHTML+=html;},appendChild(button){this.more=button;button.remove=()=>{this.more=null;};}});return elements.get(id);},createElement(){return {dataset:{}};}}
 });
 vm.runInContext(artworkSource,context);
 for(const detailSource of detailSources)vm.runInContext(detailSource,context);
 vm.runInContext(hdrLabelSource,context);
 vm.runInContext(resumeSource,context);
 vm.runInContext(source+"\nthis.shared={id:sharedCatalogueId,key:sharedCatalogueGroupKey,href:sharedCatalogueHref,route:sharedCatalogueRoute,item:sharedCatalogueItemHtml,unreachable:sharedCatalogueUnreachableHtml,detail:sharedCatalogueDetailHtml,libbar:sharedCatalogueLibbarHtml,read:sharedCatalogueRead,view:viewSharedCatalogue,page:sharedCatalogueLoadPage,home:sharedCatalogueHome};",context);
 return {context,h:context.shared,elements,requests,capture(){return {generation:1,auth:1,token:"login-a",origin:"/api/v1",route:"#/shared"};}};
}
function reply(value){return new Response(JSON.stringify(value),{headers:{"content-type":"application/json"}});}

const other={...ref,import_id:"44444444-4444-4444-8444-444444444444",server_id:"55555555-5555-4555-8555-555555555555"};
const settle=async()=>{for(let n=0;n<20;n++)await new Promise(resolve=>setImmediate(resolve));};
const movie=(reference,title,extra={})=>({source:"shared",reference,title,kind:"movie",...extra});
// A Source that answers the assignment and library-name reads the pages make first.
function shareSource(handler,groups=[ref]){
 return async path=>{
  if(path==="/shared/libraries")return reply({libraries:groups.map(g=>({...g,source_name:g.source_name||"Anna"}))});
  const names=/^\/shared\/imports\/([^/]+)\/libraries$/.exec(path);
  if(names){const rows=groups.filter(g=>g.import_id===names[1]);return reply({...rows[0],libraries:rows.map(g=>({library_id:g.library_id,name:g.name||"Movies"}))});}
  return handler(path);
 };
}
test("shared browse carries lossless compound references and never emits a local numeric route",()=>{
 const {h}=harness();const href=h.href(ref);assert.equal(h.route(href).reference.item_id,ref.item_id);
 assert.equal(h.route(h.href(ref,"library")).reference.item_id,undefined);
 assert.notEqual(h.key(ref),h.key({...ref,server_id:"44444444-4444-4444-8444-444444444444"}));
 assert.equal(h.route(h.href(ref,"library")+"?q=title%2Bspace").q,"title+space");
 assert.throws(()=>h.route(h.href(ref,"library")+"?q=x&q=y"));
 assert.ok(!href.includes("#/item/"));assert.ok(!href.includes("#/library/"));
 assert.equal(h.id("0"),"0");assert.equal(h.route(h.href({...ref,library_id:"0",item_id:"0"})).reference.item_id,"0");
 for(const id of [7,"01","-1","9223372036854775808","1/2"])assert.throws(()=>h.id(id));
 for(const hash of [href+"/extra",href.replace(ref.import_id,"%2f"),"#/shared/library/7",href.replace(ref.item_id,"01")])assert.throws(()=>h.route(hash));
});
test("shared cards escape source titles and reject foreign library and source substitution",()=>{
 const {h}=harness(),item={source:"shared",reference:ref,title:'<script>x</script>',kind:"movie"};
 assert.match(h.item(item,ref),/&lt;script>/);assert.throws(()=>h.item({...item,reference:{...ref,library_id:"7"}},ref));
 assert.throws(()=>h.item({...item,reference:{...ref,server_id:"44444444-4444-4444-8444-444444444444"}},ref));
});
test("catalogue body refuses account or B-origin changes during streaming and cancels its reader",async()=>{
 for(const field of ["AUTH_GENERATION","TOKEN","API","PAGE_RENDER_GENERATION"]){
  let resume,cancelled=false;
  const gate=new Promise(resolve=>resume=resolve);
  const {h,context,capture}=harness(async()=>new Response(new ReadableStream({async pull(controller){await gate;controller.enqueue(new TextEncoder().encode('{"libraries":[]}'));},cancel(){cancelled=true;}})));
  const pending=h.read("/shared/libraries",capture());await Promise.resolve();context[field]=field==="TOKEN"?"login-b":field==="API"?"https://other":2;resume();
  await assert.rejects(pending);assert.equal(cancelled,true);
 }
});
test("catalogue body enforces the actual4MiB limit without publishing a partial JSON response",async()=>{
 let cancelled=false;const {h,capture}=harness(async()=>new Response(new ReadableStream({start(c){c.enqueue(new Uint8Array(4*1024*1024+1));},cancel(){cancelled=true;}})));
 await assert.rejects(h.read("/shared/libraries",capture()));assert.equal(cancelled,true);
 const valid=harness(async()=>reply({title:"x".repeat(1024*1024+1)}));assert.ok((await valid.h.read("/shared/libraries",valid.capture())).title.length>1024*1024);
});
test("an unreachable Source keeps its place on the index without erasing another Source's sections",async()=>{
 const fixture=harness(async path=>{
  if(path==="/shared/continue-watching?limit=200")return reply({groups:[]});
  if(path==="/shared/libraries")return reply({libraries:[{...ref,source_name:"Offline"},{...other,source_name:"Online"}]});
  if(path.includes(ref.import_id))throw new Error("source offline");
  if(path.includes("/items?"))return reply({...other,items:[movie(other,"Good title")],next_cursor:null,total:1});
  return reply({...other,libraries:[{library_id:other.library_id,name:"Good library"}]});
 });
 await fixture.h.view(1);await settle();
 assert.match(fixture.elements.get("shared-source-0").innerHTML,/Offline’s Cinema isn’t reachable right now/);
 assert.match(fixture.elements.get("shared-source-0").innerHTML,/Try again/);
 const online=fixture.elements.get("shared-source-1").innerHTML;
 assert.match(online,/Good library/);assert.match(online,/Good title/);assert.match(online,/sx-src">Online/);assert.match(online,/view all \(1\)/);
 assert.ok(fixture.requests.every(path=>path.startsWith("/shared/")));
});
test("shared pagination encodes opaque cursors, keeps full-reference deduplication and refuses repeated cursors",async()=>{
 const item={source:"shared",reference:ref,title:"One",kind:"movie"},cursor="opaque+/=cursor";
 let calls=0;const fixture=harness(async path=>{calls++;return reply({items:[item,item],next_cursor:calls<3?cursor:null});});
 await fixture.h.page("/shared/imports/"+ref.import_id+"/libraries/"+ref.library_id+"/items",ref,fixture.capture(),"rows",{q:"title+space",sort:"title",show:"all"});
 const rows=fixture.elements.get("rows");assert.equal((rows.innerHTML.match(/<div class="t">One/g)||[]).length,1);
 await rows.more.onclick();assert.equal(calls,2);assert.ok(fixture.requests[1].includes("cursor=opaque%2B%2F%3Dcursor"));
 assert.ok(fixture.requests[0].includes("q=title%2Bspace"));assert.equal((rows.innerHTML.match(/<div class="t">One/g)||[]).length,1);
 fixture.context.AUTH_GENERATION++;await rows.more.onclick();assert.equal(calls,2,"old-account continuation cannot make another request");
});
test("Source metadata loads use at most four concurrent groups",async()=>{
 const groups=Array.from({length:8},(_,n)=>({...ref,import_id:`${String(n+1).padStart(8,"0")}-1111-4111-8111-111111111111`,source_name:`Source${n}`}));
 let active=0,maximum=0;const fixture=harness(async path=>{
  if(path==="/shared/libraries")return reply({libraries:groups});
  if(path.includes("continue-watching"))return reply({groups:[]});
  active++;maximum=Math.max(maximum,active);await new Promise(resolve=>setImmediate(resolve));active--;
  const group=groups.find(row=>path.includes(row.import_id));return reply({...group,libraries:[{library_id:group.library_id,name:group.source_name}]});
 });
 await fixture.h.view(1);assert.equal(maximum,4);assert.equal(active,0);
});
test("Continue watching never publishes an unavailable Source's items or erases another Source",async()=>{
 const fixture=harness(async path=>{
  if(path==="/shared/libraries")return reply({libraries:[ref,other]});
  if(path==="/shared/continue-watching?limit=200")return reply({groups:[ref,other]});
  const group=path.includes(ref.import_id)?ref:other;
  if(path.includes("continue-watching"))return reply({...group,availability:group===ref?"unavailable":"online",items:[{item:movie(group,group===ref?"Stale title":"Current title")}]});
  if(path.includes("/items?"))return reply({...group,items:[],next_cursor:null,total:0});
  return reply({...group,libraries:[{library_id:group.library_id,name:"Library"}]});
 });
 await fixture.h.view(1);await settle();
 const rail=fixture.elements.get("shared-continue").innerHTML;
 assert.match(rail,/Current title/);assert.ok(!rail.includes("Stale title"));
 assert.equal(fixture.elements.get("shared-continue-section").hidden,false);
 assert.match(fixture.elements.get("shared-source-0").innerHTML,/Library/);assert.match(fixture.elements.get("shared-source-1").innerHTML,/Library/);
});
test("Continue watching never shows foreign or unassigned history and keeps the assigned library",async()=>{
 const fixture=harness(async path=>{
  if(path==="/shared/libraries")return reply({libraries:[ref]});
  if(path==="/shared/continue-watching?limit=200")return reply({groups:[ref]});
  if(path.endsWith("/libraries"))return reply({...ref,libraries:[{library_id:ref.library_id,name:"Movies"}]});
  if(path.includes("/items?"))return reply({...ref,items:[],next_cursor:null,total:0});
  const items=Array.from({length:41},(_,index)=>({item:movie({...ref,item_id:String(index+1)},`Title ${index+1}`)}));
  items[5].item.reference.server_id="44444444-4444-4444-8444-444444444444";items[5].item.title="Foreign title";
  items[2].item.reference.library_id="7";items[2].item.title="Unassigned title";
  return reply({...ref,availability:"online",items});
 });
 await fixture.h.view(1);await settle();
 const rail=fixture.elements.get("shared-continue").innerHTML;
 assert.ok(!rail.includes("Foreign title"));assert.ok(!rail.includes("Unassigned title"));
 assert.ok(!rail.includes("Title 21"),"history is bounded to 20 titles per Source");
 assert.match(fixture.elements.get("shared-source-0").innerHTML,/Movies/,"invalid history does not erase the assigned library");
});
test("the index shows two assigned libraries from one Source, bounded to a row each, with view-all totals",async()=>{
 const second={...ref,library_id:"7",item_id:"9",name:"Second"};
 const fixture=harness(shareSource(async path=>{
  if(path==="/shared/continue-watching?limit=200")return reply({groups:[ref]});
  if(path.includes("continue-watching"))return reply({...ref,availability:"online",items:[ref,second].map((reference,n)=>({item:movie(reference,"Library title "+n)}))});
  const lib=/libraries\/([0-9]+)\/items\?limit=12$/.exec(path);
  assert.ok(lib,path);
  const items=Array.from({length:20},(_,n)=>movie({...ref,library_id:lib[1],item_id:String(n+1)},`L${lib[1]}-${n}`));
  return reply({...ref,items,next_cursor:"more",total:lib[1]==="7"?412:20});
 },[ref,second]));
 await fixture.h.view(1);await settle();
 const html=fixture.elements.get("shared-source-0").innerHTML;
 assert.match(html,/Movies/);assert.match(html,/Second/);
 assert.equal((html.match(/class="poster /g)||[]).length,24,"12 cards per library at most");
 assert.match(html,/view all \(412\)/);assert.match(html,/view all \(20\)/);
 assert.ok(html.includes(`#/shared/library/${ref.import_id}/${ref.server_id}/${ref.catalogue_epoch}/7`));
 assert.ok(fixture.requests.includes(`/shared/imports/${ref.import_id}/libraries/7/items?limit=12`));
 const rail=fixture.elements.get("shared-continue").innerHTML;
 assert.match(rail,/Library title 0/);assert.match(rail,/Library title 1/);assert.ok(!rail.includes("Local"));
});
test("Home reads the newest titles of a shared library that is only a Shortcuts tile",async()=>{
 const tile={key:"shared:tile",kind:"shared_library",import_id:ref.import_id,library_id:ref.library_id};
 const fixture=harness(shareSource(async path=>{
  assert.equal(path,`/shared/imports/${ref.import_id}/libraries/${ref.library_id}/items?limit=12`);
  return reply({...ref,items:[movie(ref,"Newest")],next_cursor:null,total:1});
 }));
 const found=[];
 await fixture.h.home({layout:[],shortcuts:[tile]},fixture.capture(),(key,library)=>found.push([key,library]));
 const last=found.at(-1);
 assert.equal(last[0],"shared:tile");assert.equal(last[1].name,"Movies");
 assert.equal(last[1].items.length,1,"the tile has a title to picture");assert.equal(last[1].total,1);
});
test("the index never lists a library the viewer is not assigned",async()=>{
 const fixture=harness(async path=>{
  if(path==="/shared/continue-watching?limit=200")return reply({groups:[]});
  if(path==="/shared/libraries")return reply({libraries:[{...ref,source_name:"Anna"}]});
  if(path.includes("/items?"))return reply({...ref,items:[],next_cursor:null,total:0});
  return reply({...ref,libraries:[{library_id:ref.library_id,name:"Mine"},{library_id:"7",name:"Not mine"}]});
 });
 await fixture.h.view(1);await settle();
 const html=fixture.elements.get("shared-source-0").innerHTML;assert.match(html,/Mine/);assert.ok(!html.includes("Not mine"));
 assert.ok(fixture.requests.every(path=>!path.includes("/libraries/7/")));
});

test("Shared launch refetches current delivery and retains string file identity and resume",async()=>{
 const fixture=harness(),launches=[],fileContext={source_file_id:"9007199254740993"};
 fixture.context.SHARED_DECISION={details:async()=>({detail:{delivery_status:"available",item:{title:"Fresh",reference:ref},watch:{position_ms:12500,watched:false}},files:[{context:fileContext,file:{duration_ms:90000}}]})};
 fixture.context.play=(...args)=>{launches.push(args);};
 vm.runInContext("this.launch=sharedCataloguePlay",fixture.context);
 await fixture.context.launch(ref,"9007199254740993",fixture.capture());
 assert.equal(launches[0][0],"9007199254740993");assert.equal(launches[0][2],12500);assert.equal(launches[0][4].fileContext,fileContext);
 fixture.context.SHARED_DECISION.details=async()=>({detail:{delivery_status:"unavailable"},files:[]});
 await assert.rejects(fixture.context.launch(ref,"9007199254740993",fixture.capture()));assert.equal(launches.length,1);
 fixture.context.AUTH_GENERATION++;await assert.rejects(fixture.context.launch(ref,"9007199254740993",fixture.capture()));assert.equal(launches.length,1);
});
test("next episode retains the Cinema label without forcing original quality",async()=>{
 const fixture=harness(),plays=[];
 const fileContext={source_file_id:"77"};
 fixture.context.SHARED_DECISION={details:async()=>({
   detail:{delivery_status:"available",item:{title:"Episode",reference:ref}},
   files:[{context:fileContext,file:{duration_ms:75000}}]
 })};
 fixture.context.play=(...args)=>{plays.push(args[4]);};
 fixture.context.playbackResumeMs=()=>0;
 await fixture.context.sharedCatalogueLaunch(ref,null,()=>true,false,null,"Maya");
 assert.equal(plays[0].sharedSourceName,"Maya");
 assert.equal(plays[0].sharedOriginal,false);
 await fixture.context.sharedCatalogueLaunchSelection(ref,"77",()=>true,false,null,"Maya",true);
 assert.equal(plays[1].sharedSourceName,"Maya");
 assert.equal(plays[1].sharedOriginal,true);
});
test("Shared launch resumes a partial rewatch without clearing watched history",async()=>{
 const fixture=harness(),launches=[],fileContext={source_file_id:"77"};
 const watch={position_ms:45000,duration_ms:90000,watched:true};
 fixture.context.SHARED_DECISION={details:async()=>({detail:{delivery_status:"available",item:{title:"Rewatch",reference:ref},watch},files:[{context:fileContext,file:{duration_ms:90000}}]})};
 fixture.context.play=(...args)=>{launches.push(args);};
 vm.runInContext("this.launch=sharedCataloguePlay",fixture.context);
 await fixture.context.launch(ref,"77",fixture.capture());
 assert.equal(launches[0][2],45000);assert.equal(watch.watched,true);
 watch.position_ms=85500;
 await fixture.context.launch(ref,"77",fixture.capture());
 assert.equal(launches[1][2],0,"the 95% completion boundary still starts over");
 watch.position_ms=-1;
 await assert.rejects(fixture.context.launch(ref,"77",fixture.capture()),/Shared timeline unavailable/);
 assert.equal(launches.length,2);
});

test("an expired or substituted Source cursor reopens the list once instead of retrying a dead cursor",async()=>{
 for(const code of ["sharing_cursor_expired","sharing_query_changed","sharing_cursor_invalid"]){
  const item=n=>({source:"shared",reference:{...ref,item_id:String(n)},title:"Item "+n,kind:"movie"});
  let calls=0;const fixture=harness(async path=>{calls++;
   if(path.includes("cursor="))throw Object.assign(new Error("cursor refused"),{status:410,code});
   return reply({items:[item(1),item(2)],next_cursor:calls===1?"opaque-1":null});});
  const {item_id:_,...library}=ref;
  await fixture.h.page("/shared/imports/"+ref.import_id+"/libraries/"+ref.library_id+"/items",library,fixture.capture(),"rows");
  const rows=fixture.elements.get("rows");await rows.more.onclick();
  assert.equal(calls,3,code);assert.ok(fixture.requests[1].includes("cursor=opaque-1"));assert.ok(!fixture.requests[2].includes("cursor="),"fresh open");
  assert.match(rows.innerHTML,/reopened from the start/);assert.equal((rows.innerHTML.match(/<div class="t">Item 1/g)||[]).length,1);
  assert.equal(rows.more,null,"the reopened list ended without another dead cursor");
 }
 // Other refusals keep the existing retry affordance and never reopen.
 let calls=0;const fixture=harness(async path=>{calls++;if(path.includes("cursor="))throw Object.assign(new Error("offline"),{status:503,code:"sharing_source_unavailable"});
  return reply({items:[{source:"shared",reference:ref,title:"Kept",kind:"movie"}],next_cursor:"opaque"});});
 await fixture.h.page("/shared/imports/"+ref.import_id+"/libraries/"+ref.library_id+"/items",ref,fixture.capture(),"rows");
 const rows=fixture.elements.get("rows"),button=rows.more;button.disabled=false;await button.onclick();
 assert.equal(calls,2);assert.equal(button.disabled,false);assert.match(rows.innerHTML,/Kept/);
});

test("a show page renders its seasons instead of refusing children as a changed source",async()=>{
 const show={...ref,item_id:"100"},season={...ref,item_id:"9007199254740995"};
 const fixture=harness(shareSource(async path=>{
  if(path.endsWith("/items/100"))return reply({item:{source:"shared",reference:show,title:"Show",kind:"show"},files:[],delivery_status:"unavailable",watch:null});
  if(path.includes("/items/100/children"))return reply({items:[{source:"shared",reference:season,title:"Season 1",kind:"season"}],next_cursor:null});
  throw new Error("unexpected "+path);
 }));
 const route=fixture.h.href(show);fixture.context.location.hash=route;
 await fixture.h.view(1);
 const children=fixture.elements.get("shared-children").innerHTML;
 assert.match(children,/Season 1/);assert.ok(!children.includes("unavailable"),children);
 assert.ok(!fixture.elements.get("shared-catalogue").innerHTML.includes("Mark watched"),"a show has no single watched state");
});
test("Shared next episode follows Source order through B and mints a fresh authorized start",async()=>{
 const fixture=harness(),reads=[],launches=[];
 const at=id=>({...ref,library_id:"12",item_id:id});
 const tree={"100":{kind:"show"},"200":{kind:"season",parent:"100"},"201":{kind:"season",parent:"100"},"9007199254740993":{kind:"episode",parent:"200"},"9007199254740994":{kind:"episode",parent:"200"},"9007199254740995":{kind:"episode",parent:"201"}};
 const children={"100":["200","201"],"200":["9007199254740993","9007199254740994"],"201":["9007199254740995"]};
 const read=async path=>{reads.push(path);
  const child=/\/items\/([0-9]+)\/children\?limit=200$/.exec(path);
  if(child)return {items:children[child[1]].map(id=>({source:"shared",reference:at(id),kind:tree[id].kind,title:id})),next_cursor:null};
  const id=/\/items\/([0-9]+)$/.exec(path)[1];
  return {item:{source:"shared",reference:at(id),kind:tree[id].kind,parent:tree[id].parent?at(tree[id].parent):null}};};
 vm.runInContext("this.next=sharedCatalogueNextEpisode;this.launch=sharedCatalogueLaunch",fixture.context);
 assert.equal((await fixture.context.next(at("9007199254740993"),read)).item_id,"9007199254740994","exact huge-ID order");
 assert.equal((await fixture.context.next(at("9007199254740994"),read)).item_id,"9007199254740995","rolls into the next season");
 assert.equal(await fixture.context.next(at("9007199254740995"),read),null,"end of the series");
 assert.ok(reads.every(path=>path.startsWith("/shared/imports/"+ref.import_id+"/items/")),"never a Local route");
 await assert.rejects(fixture.context.next(at("9007199254740993"),async path=>{const value=await read(path);
  if(value.items)value.items[0].reference={...value.items[0].reference,server_id:"44444444-4444-4444-8444-444444444444"};return value;}),/Shared source changed/);
 const fresh={source_file_id:"77"};
 fixture.context.SHARED_DECISION={details:async reference=>{launches.push(["details",reference.item_id]);return {detail:{delivery_status:"available",item:{title:"Next",reference},watch:{position_ms:5000,watched:true}},files:[{context:fresh,file:{duration_ms:1000}}]};}};
 fixture.context.play=(...args)=>{launches.push(args);};
 await fixture.context.launch(at("9007199254740994"),null,()=>true);
 assert.deepEqual(launches[0],["details","9007199254740994"],"a new authorized start reads fresh details");
 assert.equal(launches[1][0],"77");assert.equal(launches[1][2],0,"a watched next episode starts from the beginning");assert.equal(launches[1][4].fileContext,fresh);
 fixture.context.SHARED_DECISION.details=async()=>({detail:{delivery_status:"unavailable"},files:[]});
 await assert.rejects(fixture.context.launch(at("9007199254740994"),null,()=>true));assert.equal(launches.length,2);
});
test("manual Shared watched state posts only to the B-private Shared route",async()=>{
 const fixture=harness(async path=>reply({updated:1,watch:{sequence:3,position_ms:0,watched:false}})),bodies=[];
 const api=fixture.context.api;fixture.context.api=async(path,options)=>{bodies.push(options);return api(path,options);};
 vm.runInContext("this.watched=sharedCatalogueSetWatched",fixture.context);
 await fixture.context.watched(ref,false);await fixture.context.watched(ref,true);
 const route=`/shared/imports/${ref.import_id}/items/${ref.item_id}/watched`;
 assert.deepEqual(fixture.requests,[route,route]);
 assert.deepEqual(bodies.map(o=>[o.method,o.body.watched]),[["POST",false],["POST",true]]);
 await assert.rejects(fixture.context.watched(ref,"false"));assert.equal(fixture.requests.length,2);
});


test("Shared movie detail formats milliseconds and does not request unsupported children",async()=>{
 const f=harness(shareSource(path=>{assert.ok(!path.includes("/children"));return reply({item:{source:"shared",reference:ref,title:"Twelve minutes",kind:"movie"},delivery_status:"available",files:[{file_id:"1",reference:{item:ref,file_id:"1"},duration_ms:720000,video_codec:"h264"}]});}));
 const durations=[];f.context.fmtDur=ms=>{durations.push(ms);return "12:00";};
 f.context.location.hash=f.h.href(ref);await f.h.view(1);
 assert.ok(durations.length>0);assert.ok(durations.every(ms=>ms===720000));assert.match(f.elements.get("shared-catalogue").innerHTML,/12:00/);
 assert.equal(f.requests.filter(path=>path.includes("/children")).length,0);
});

test("shared details render delivered enrichment and track facts without local item actions",()=>{
 const f=harness(),file={file_id:"7",reference:{item:ref,file_id:"7"},video_codec:"hevc",width:3840,height:2160,bit_depth:10,hdr:"hdr10",duration_ms:8640000,container:"mkv",size:"9007199254740993",audio_streams:[{codec:"eac3",channels:8,language:"eng",title:"<Atmos>"}],subtitle_streams:[{codec:"subrip",language:"fra",forced:true,hearing_impaired:true,title:'<script>bad</script>'}]};
 const html=f.h.detail({item:{source:"shared",reference:ref,title:"Film",kind:"movie",year:2016,genres:["Drama","<script>genre</script>"],presentation:{runtime_ms:8640000,air_date:"2016-01-15",ratings:[{source:"imdb",value:7.3,scale:10,votes:12000}]}},files:[file],delivery_status:"available"},ref,null);
 for(const text of ["2016","Drama","2160p","3840×2160","HEVC","HDR10","7.1","fra","forced","SDH","IMDb","7.3","12,000","Released 2016-01-15"])assert.ok(html.includes(text),text);
 assert.ok(!html.includes("<script>"));assert.match(html,/&lt;script>bad/);assert.match(html,/data-shared-play="0"/);
 assert.ok(!html.includes("#/item/"));assert.ok(!html.includes("refreshMediaPreparation"));assert.ok(!html.includes("openEdit"));
 assert.match(f.h.detail({item:{source:"shared",reference:ref,title:"Old source",kind:"movie"},files:[file],delivery_status:"unavailable"},ref,null),/data-shared-play="0" disabled/);
 assert.throws(()=>f.h.detail({item:{source:"shared",reference:ref,title:"Bad",kind:"movie"},files:[{...file,reference:{item:{...ref,library_id:"9"},file_id:"7"}}]},ref,null),/Shared file changed/);
});

const libraryHref=suffix=>`#/shared/library/${ref.import_id}/${ref.server_id}/${ref.catalogue_epoch}/${ref.library_id}`+suffix;
test("library routes accept q, sort and show; index and item routes refuse every one of them",()=>{
 const {h}=harness();
 assert.deepEqual({...h.route(libraryHref("")),reference:undefined},{kind:"library",q:"",sort:"title",show:"all",reference:undefined});
 for(const sort of ["title","added","year","resolution"])assert.equal(h.route(libraryHref("?sort="+sort)).sort,sort);
 for(const show of ["all","unwatched","inprogress","watched"])assert.equal(h.route(libraryHref("?show="+show)).show,show);
 const full=h.route(libraryHref("?q=a%20b&sort=year&show=watched"));
 assert.equal(full.q,"a b");assert.equal(full.sort,"year");assert.equal(full.show,"watched");assert.equal(full.reference.library_id,ref.library_id);
 for(const bad of ["?sort=name","?show=seen","?show=In%20progress","?sort=year&sort=added","?show=all&show=all","?x=1","?q=a&q=b","?q="+"x".repeat(513),"?q=a%00b","?sort=year?q=x"])assert.throws(()=>h.route(libraryHref(bad)),bad);
 for(const filter of ["?q=x","?sort=year","?show=watched"]){
  assert.throws(()=>h.route("#/shared"+filter),filter);assert.throws(()=>h.route(h.href(ref)+filter),filter);
 }
 assert.equal(h.route("#/shared").kind,"index");assert.equal(h.route(h.href(ref)).kind,"item");
});
test("a library page with sorts and a total shows the Sort select and the item count; the read carries the chosen filters",async()=>{
 const fixture=harness(shareSource(async path=>reply({...ref,items:[movie(ref,"One")],next_cursor:null,total:412,sorts:["title","added","year","resolution","bogus"]})),["shared-sort"]);
 fixture.context.location.hash=libraryHref("?sort=year&show=unwatched&q=x");
 await fixture.h.view(1);
 const items=fixture.requests.find(path=>path.includes("/items"));
 assert.equal(items,`/shared/imports/${ref.import_id}/libraries/${ref.library_id}/items?limit=100&q=x&sort=year&show=unwatched`);
 const bar=fixture.elements.get("shared-libbar").innerHTML;
 assert.match(bar,/id="shared-sort"/);assert.match(bar,/<option value="year" selected>/);assert.match(bar,/Recently added/);assert.ok(!bar.includes("bogus"));
 assert.match(bar,/<option value="unwatched" selected>Unwatched/);assert.match(bar,/Everything/);assert.match(bar,/In progress/);assert.match(bar,/Watched/);
 assert.match(bar,/id="shared-search"/);assert.match(bar,/id="shared-query"[^>]*value="x"/);assert.match(bar,/Search this library/);
 assert.equal(fixture.elements.get("libcount").textContent,"412 items");
 const page=fixture.elements.get("shared-catalogue").innerHTML;
 assert.match(page,/phtitle">Movies<span class="pill acc sx-src">Anna/);assert.match(page,/Home/);assert.match(page,/href="#\/libraries">Libraries</);
 assert.match(fixture.elements.get("shared-items").innerHTML,/class="t">One/);
});
test("a v1 Source that lists only title sorting and gives no total hides the Sort select and counts what it loaded",async()=>{
 const fixture=harness(shareSource(async path=>reply({...ref,items:[movie(ref,"One"),movie({...ref,item_id:"2"},"Two")],next_cursor:null,sorts:["title"]})),["shared-sort"]);
 fixture.context.location.hash=libraryHref("");
 await fixture.h.view(1);
 assert.ok(!fixture.elements.get("shared-catalogue").innerHTML.includes('id="shared-sort"'));
 assert.ok(!fixture.elements.has("shared-libbar")||fixture.elements.get("shared-libbar").innerHTML==="","the bar is never rebuilt with a Sort select");
 assert.ok(!fixture.h.libbar({sort:"title",show:"all",q:""},["title"]).includes("shared-sort"));
 assert.match(fixture.h.libbar({sort:"title",show:"all",q:"<b>"},["title"]),/value="&lt;b>"/);
 assert.equal(fixture.elements.get("libcount").textContent,"2 items");
 assert.ok(fixture.requests.find(path=>path.includes("/items")).endsWith("/items?limit=100"),"default sort and show add no parameters");
});
test("a library page refuses an unassigned library and an unreachable Cinema keeps the standard box",async()=>{
 const unassigned=harness(shareSource(async()=>reply({items:[]})));unassigned.context.location.hash=libraryHref("").replace(ref.library_id,"7");
 await unassigned.h.view(1);assert.match(unassigned.elements.get("shared-catalogue").innerHTML,/not assigned/);
 assert.ok(!unassigned.requests.some(path=>path.includes("/items")));
 const away=harness(shareSource(async()=>{throw new Error("offline");}));away.context.location.hash=libraryHref("");
 await away.h.view(1);assert.match(away.elements.get("shared-catalogue").innerHTML,/Anna’s Cinema isn’t reachable right now/);
});
test("cards use the local format with resolution badge, watched mark and progress bar",()=>{
 const {h}=harness(),at=n=>({...ref,item_id:String(n)}),{item_id:_unused,...lib}=ref;
 const watched=h.item({...movie(at(1),"Seen",{year:2016,resolution:2160,watch:{watched:true,position_ms:0,duration_ms:1000}})},lib);
 assert.match(watched,/<a class="poster k-movie" href="#\/shared\/item\//);assert.match(watched,/<span class="badge">✓<\/span>/);
 assert.match(watched,/<span class="resbadge resgrad r4k">/);assert.match(watched,/<span class="stxt">2016<\/span>/);assert.ok(!watched.includes('class="prog"'));
 assert.match(watched,/class="artbox"><div class="art">/);assert.match(watched,/<div class="meta"><div class="t">Seen<\/div>/);assert.ok(!watched.includes("<strong"));
 const partial=h.item(movie(at(2),"Half",{resolution:1080,watch:{watched:false,position_ms:30000,duration_ms:120000}}),lib);
 assert.match(partial,/<div class="prog"><i style="width:25%"><\/i><\/div>/);assert.ok(!partial.includes("badge\">✓")&&!partial.includes(" unw"));assert.match(partial,/resbadge resgrad r1080/);
 const fresh=h.item(movie(at(3),"New"),lib);assert.match(fresh,/class="poster k-movie unw"/);assert.ok(!fresh.includes("resbadge")&&!fresh.includes("prog"));
 const episode=h.item({source:"shared",reference:at(4),title:"Pilot",kind:"episode",season_number:2,episode_number:5},lib,null,"Anna");
 assert.match(episode,/k-episode/);assert.match(episode,/<span class="stxt">S2E5<\/span>/);assert.match(episode,/<div class="shared-card-source" title="Anna">Anna<\/div>/);
 for(const resolution of [0,-1,1.5,"2160",70000])assert.ok(!h.item(movie(at(5),"X",{resolution}),lib).includes("resbadge"),String(resolution));
 assert.throws(()=>h.item(movie({...at(6),library_id:"7"},"Foreign library"),lib));
});
test("the item page offers Resume and Start over when partly watched and disables Play when not deliverable",()=>{
 const f=harness(),file={file_id:"7",reference:{item:ref,file_id:"7"},duration_ms:7200000,height:2160,width:3840,video_codec:"hevc"};
 const trail={source:"Anna",crumbs:[{href:"#/",label:"Home"},{href:"#/libraries",label:"Libraries"},{href:"#/shared/library/x",label:"Movies"},{label:"Film"}]};
 const make=(watch,status="available",files=[file])=>f.h.detail({item:{source:"shared",reference:ref,title:"Film",kind:"movie"},files,delivery_status:status,watch},ref,null,trail);
 const resume=make({position_ms:600000,watched:false});
 assert.match(resume,/class="btnplay" data-shared-play="0">▶ Resume · 600000</);assert.match(resume,/data-shared-start="1">Start over/);assert.match(resume,/Mark watched/);assert.match(resume,/class="playinfo"/);
 assert.match(resume,/Shared by Anna/);assert.match(resume,/class="hero shared-detail"/);assert.match(resume,/class="dhead"/);assert.match(resume,/class="vbadges"/);
 assert.match(resume,/Home<\/a><span class="sep">\/<\/span><a href="#\/libraries">Libraries<\/a><span class="sep">\/<\/span><a href="#\/shared\/library\/x">Movies<\/a><span class="sep">\/<\/span><span class="cur">Film/);
 assert.ok(!resume.includes("Play this version"),"one file has no per-version button");
 const fresh=make({position_ms:0,watched:false});assert.match(fresh,/▶ Play</);assert.ok(!fresh.includes("Start over")&&!fresh.includes("Resume"));
 const seen=make({position_ms:600000,watched:true});assert.match(seen,/▶ Play</);assert.ok(!seen.includes("Start over"));assert.match(seen,/Mark unwatched/);
 const gone=make({position_ms:600000,watched:false},"unavailable");
 assert.match(gone,/class="btnplay" data-shared-play="0" disabled>/);assert.match(gone,/data-shared-start="1" disabled>/);assert.match(gone,/Playback is not available for this shared item yet\./);
 assert.match(make(null),/▶ Play</);
 const many=make({},"available",[file,{...file,file_id:"8",reference:{item:ref,file_id:"8"}}]);assert.equal((many.match(/Play this version/g)||[]).length,2);
 for(const text of ["openEdit","refreshMediaPreparation","Edit","Refresh artwork"])assert.ok(!resume.includes(text),text);
});
test("Start over forces the beginning and a failed Play shows the not-reachable note without publishing after a route change",async()=>{
 const fixture=harness(),launches=[],fileContext={source_file_id:"77"};
 fixture.context.SHARED_DECISION={details:async()=>({detail:{delivery_status:"available",item:{title:"Film",reference:ref},watch:{position_ms:45000,duration_ms:90000,watched:false}},files:[{context:fileContext,file:{duration_ms:90000}}]})};
 fixture.context.play=(...args)=>{launches.push(args);};
 vm.runInContext("this.launch=sharedCataloguePlay;this.raw=sharedCatalogueLaunch",fixture.context);
 await fixture.context.launch(ref,"77",fixture.capture());await fixture.context.launch(ref,"77",fixture.capture(),true);await fixture.context.raw(ref,"77",()=>true,true);
 assert.deepEqual(launches.map(args=>args[2]),[45000,0,0]);assert.equal(launches[1][4].fileContext,fileContext);
 // The item page: a failing Play reports the other Cinema, and a stale page publishes nothing.
 const film={...ref,item_id:"5"},file={file_id:"77",reference:{item:film,file_id:"77"},duration_ms:90000};
 const page=harness(shareSource(async()=>reply({item:movie(film,"Film"),files:[file],delivery_status:"available",watch:{position_ms:45000,watched:false}})));
 const button=new page.context.HTMLButtonElement();button.dataset={sharedPlay:"0"};
 const mount=page.context.document.getElementById("shared-catalogue");mount.querySelectorAll=selector=>selector==="button[data-shared-play]"?[button]:[];
 page.context.location.hash=page.h.href(film);
 page.context.SHARED_DECISION={details:async()=>{throw new Error("Anna is away");}};
 await page.h.view(1);assert.equal(typeof button.onclick,"function");
 await button.onclick();
 const note=page.elements.get("shared-play-note").innerHTML;assert.match(note,/class="sx-note bad"/);assert.match(note,/Anna’s Cinema isn’t reachable right now/);assert.match(note,/Try again/);
 page.elements.get("shared-play-note").innerHTML="";page.context.location.hash="#/shared";
 await button.onclick();assert.equal(page.elements.get("shared-play-note").innerHTML,"","a changed route publishes no failure note");
});
test("a TV library offers no watch filter (history is per episode) and never sends one",async()=>{
 const groups=[{...ref,name:"TV Shows"}];
 const fixture=harness(async path=>{
  if(path==="/shared/libraries")return reply({libraries:groups.map(g=>({...g,source_name:"Anna"}))});
  if(/\/libraries$/.test(path))return reply({...ref,libraries:[{library_id:ref.library_id,name:"TV Shows",kind:"shows"}]});
  return reply({...ref,items:[],next_cursor:null,sorts:["title"]});
 },["shared-sort"]);
 fixture.context.location.hash=libraryHref("?show=watched");
 await fixture.h.view(1);
 assert.ok(!fixture.elements.get("shared-catalogue").innerHTML.includes('id="shared-show"'));
 assert.ok(fixture.requests.find(path=>path.includes("/items")).endsWith("/items?limit=100"),"no show parameter reaches the server");
});
test("the index reads one Source's libraries one at a time, then the history rail",async()=>{
 const groups=[{...ref,name:"Movies"},{...ref,library_id:"7",name:"Kids"}];let active=0,peak=0;const order=[];
 const fixture=harness(async path=>{
  if(path==="/shared/libraries")return reply({libraries:groups.map(g=>({...g,source_name:"Anna"}))});
  if(path==="/shared/continue-watching?limit=200"){order.push("history");return reply({groups:[]});}
  if(/\/libraries$/.test(path))return reply({...ref,libraries:groups.map(g=>({library_id:g.library_id,name:g.name}))});
  if(path.includes("/items")){active++;peak=Math.max(peak,active);await new Promise(r=>setTimeout(r,5));active--;order.push("items");return reply({...ref,items:[],next_cursor:null});}
  return reply({});
 });
 fixture.context.location.hash="#/shared";
 await fixture.h.view(1);await settle();
 assert.equal(peak,1,"the receiver admits one catalogue read per import at a time");
 assert.deepEqual([...order],["items","items","history"]);
});

// The sizes, the address and the picture itself are checked in a real browser
// by shared-watch-stage.browser.cjs; this keeps the ownership rule in CI.
function watchHarness(hash){
  const el={classList:{add(){},remove(){},toggle(){},contains:()=>false},style:{},setAttribute(){},removeAttribute(){},inert:true};
  const calls=[],context={calls,console,JSON,Object,String,location:{hash},localStorage:{getItem:()=>null,setItem(){}},
    window:{innerWidth:1440,innerHeight:900,scrollY:0,addEventListener(){}},document:{getElementById:()=>el,addEventListener(){}},
    exactWireId:value=>String(value.id),sharedCatalogueHref:r=>"#/shared/item/"+r.item_id};
  vm.createContext(context);
  vm.runInContext(fs.readFileSync("crates/plurxd/src/web/player/watch-presentation.js","utf8"),context);
  vm.runInContext(`watchLayout=()=>{};watchMount=()=>calls.push("local");watchMountShared=()=>calls.push("shared");
    WATCH_ITEM_PAGE={item:{id:20,kind:"movie"},files:[{id:120}]};`,context);
  return context;
}
test("a Shared play begun on its page takes that page's slot and never the local item with the same file number",()=>{
  const meta={title:"Shared film",kind:"movie",sharedReference:{item_id:"5"},sharedCrumbs:[{label:"Shared film"}]};
  const c=watchHarness("#/shared/item/5");c.meta=meta;
  const run=code=>vm.runInContext(code,c);
  assert.equal(run('watchPrepare("120",meta).page'),null);
  assert.deepEqual(Array.from(c.calls),["shared"]);
  assert.equal(run("WATCH.mode"),"slot");
  assert.equal(run('watchPrepare("120",meta).page'),null,"a reopen for quality or retry stays Shared");
  assert.equal(run('watchPrepare("120",{...meta,sharedCrumbs:undefined,title:"Next"}).shared.crumbs.at(-1).label'),"Next");
  const elsewhere=watchHarness("#/shared");elsewhere.meta=meta;
  assert.equal(vm.runInContext('watchPrepare("120",meta);WATCH.mode',elsewhere),"full","no page of its own, no slot");
  const local=watchHarness("#/item/20");
  assert.equal(vm.runInContext('watchPrepare("120",{}).page===WATCH_ITEM_PAGE&&WATCH.mode',local),"slot");
  assert.deepEqual(Array.from(local.calls),["local"]);
});

test("shared grid shows the available resolution from import facts without a title request",()=>{
 const {context:c,requests}=harness();
 // The local policy in C5's import fixture is not the merged policy.
 const {maya,tom,alex}={
  maya:{"effective":{"max_bitrate_kbps":40000},"source_limits":{"max_height":1080,"max_bitrate_kbps":20000,"allow_hdr":true,"allow_dolby_vision":false,"allow_dv_processing":false,"when_over_limit":"convert","max_streams":4}},
  tom:{"effective":{"max_bitrate_kbps":12000,"max_height":1080},"source_limits":{}},
  alex:{"effective":{"max_bitrate_kbps":40000},"source_limits":"unknown"}
 };
 assert.equal(c.sharedGridBadge({dynamic_range:"sdr"},2160,maya),"4K → 1080p");
 assert.equal(c.sharedLimitSummary(maya),"Up to 1080p · 20 Mb/s");
 assert.equal(c.sharedGridBadge({dynamic_range:"sdr"},720,maya),"720p");
 assert.equal(c.sharedLimitSummary(tom),"Up to 1080p · 12 Mb/s");
 assert.equal(c.sharedGridBadge({dynamic_range:"hdr10"},2160,tom),"4K → 1080p");
 assert.equal(c.sharedLimitSummary(alex),"40 Mb/s");
 assert.equal(c.sharedGridBadge({},2160,alex),"4K");
 const both={effective:{max_height:720,max_bitrate_kbps:8000,allow_hdr:false},source_limits:maya.source_limits};
 assert.equal(c.sharedGridBadge({dynamic_range:"hdr10"},2160,both),"4K → 720p SDR");
 assert.equal(c.sharedLimitSummary(both),"Up to 720p · 8 Mb/s");
 const card=c.sharedCatalogueItemHtml(movie(ref,"Seaside",{resolution:2160}),{...ref,...maya},null,"Maya’s Cinema");
 assert.match(card,/resbadge[^>]*>4K → 1080p<.span>.*class="meta"/);
 assert.doesNotMatch(card.split('class="meta"')[1],/resbadge/);
 assert.equal(requests.length,0);
});

test("shared decision attributes the conversion and an original override is offered only for link fit",()=>{
 const {context:c}=harness();
 // Decision projections from the C5 fixtures, including absence of a sample.
 const decisions={
  original:{"limits":{"effective":{},"bound_by":{},"reduced":[]},"fit":{"measured":true,"link_kbps":84000,"delivered_kbps":52000,"original_kbps":52000,"link_bound":false,"original_fits":true}},
  limited:{"limits":{"effective":{"max_height":1080,"max_bitrate_kbps":20000,"allow_hdr":true,"allow_dolby_vision":false,"allow_dv_processing":false,"when_over_limit":"convert","max_streams":4},"bound_by":{"max_height":"source","max_bitrate_kbps":"source","allow_dolby_vision":"source","allow_dv_processing":"source"},"reduced":["resolution","bitrate","dolby_vision"]},"fit":{"measured":true,"link_kbps":38000,"delivered_kbps":12000,"original_kbps":78000,"link_bound":false,"original_fits":false}},
  link_bound:{"limits":{"effective":{},"bound_by":{},"reduced":[]},"fit":{"measured":true,"link_kbps":38000,"delivered_kbps":25000,"original_kbps":66000,"link_bound":true,"original_fits":false}},
  not_offered:{"code":"sharing_limits_not_offered"},
  unmeasured:{"limits":{"effective":{},"bound_by":{},"reduced":[]},"fit":{"measured":false,"link_kbps":null,"delivered_kbps":9000,"original_kbps":9000,"link_bound":false,"original_fits":null}}
 };
 const render=(key,source)=>c.sharedPlanHtml(c.sharedLimitPlan({...decisions[key],source:{height:2160,dynamic_range:"dv"},
   method:key==="original"?"direct_play":"transcode"},source));
 assert.match(render("original","Rob"),/Plays as the original/);
 const capped=render("limited","<img>");
 assert.match(capped,/Limited by &lt;img>/);
 assert.match(capped,/1080p/);
 assert.doesNotMatch(capped,/data-original|<img>|DV processing/);
 const info=c.sharedLimitInfo(c.sharedLimitPlan(decisions.limited,"Maya"));
 assert.match(info,/resolution, bitrate, Dolby Vision/);
 assert.doesNotMatch(info,/DV processing/);
 const reduced={...decisions.limited.limits,reduced:["resolution"]};
 const single=c.sharedPlanHtml(c.sharedLimitPlan({limits:reduced,source:{height:2160,dynamic_range:"sdr"}},"Maya"));
 assert.doesNotMatch(single,/without Dolby Vision|DV processing|20 Mb/);
 assert.match(single,/Maya.*1080p/);
 assert.match(c.sharedRefusalHtml(decisions.not_offered.code,"Dana",{max_height:1080},{height:2160}),/1080p.*Ask Dana to allow 4K or conversion/);
 assert.match(render("link_bound","Tom"),/data-original/);
 assert.match(render("unmeasured","Rob"),/not measured yet/);
 assert.match(c.sharedRefusalHtml(decisions.not_offered.code,"Dana"),/Ask Dana/);
 assert.match(c.sharedRefusalHtml("sharing_decision_busy","Dana"),/check right now/);
});

test("preview uses the selected context without launching and ignores a retired page",async()=>{
 const {context:c,capture}=harness();
 const context={source_file_id:"11"},calls=[];
 const target={isConnected:true,innerHTML:"Checking",querySelector:()=>null};
 const mount={querySelector:()=>target};
 c.SHARED_DECISION={details:async()=>({detail:{delivery_status:"available"},files:[{context,file:{height:1080}}]})};
 c.qualityForce=()=>"auto";
 c.prePlaySelection=()=>({audio:2});
 c.askDecision=async(file,force,selection)=>{calls.push([file,force,selection.audio]);throw new Error("busy");};
 const check=()=>c.sharedCheckPlan(mount,ref,capture(),{source:"Rob"},{file_id:"11"},[]);
 await check();
 assert.deepEqual(calls,[[context,"auto",2]]);
 assert.match(target.innerHTML,/check right now/);
 target.innerHTML="next page";
 c.askDecision=async()=>{target.isConnected=false;return {method:"direct_play",limits:{effective:{}}};};
 await check();
 assert.equal(target.innerHTML,"next page");
});

test("assignment rows provide viewer facts across one share without an admin read",async()=>{
 const fixture=harness(shareSource(async()=>reply({}),[{...ref,effective:{max_bitrate_kbps:40000},
  source_limits:{max_height:1080,max_bitrate_kbps:20000}}]));
 const groups=await fixture.context.sharedCatalogueAssigned(fixture.capture());
 const group=[...groups.values()][0];
 assert.equal(fixture.context.sharedLimitSummary(group),"Up to 1080p · 20 Mb/s");
 assert.deepEqual(fixture.requests,["/shared/libraries"]);
});

test("the original override is consumed before player metadata can be reused by a quality restart",async()=>{
 const saved=[],requests=[],stop=new Error("stop before opening video");
 const context=vm.createContext({
  playerHandoffWanted:()=>false,
  playbackFileContextForPlay:(_,meta)=>meta.fileContext,
  beginPlayAttempt:(_id,_title,_resume,_duration,meta)=>{saved.push(meta);return {};},
  capturePlayInputs:()=>({}),document:{getElementById(){throw stop;}},
  qualityForce:()=>"transcode",
  askDecision:(_,force)=>{requests.push(force);throw stop;}
 });
 const playerSource=fs.readFileSync("crates/plurxd/src/web/player/decode-tiers.js","utf8");
 const extract=signature=>{
   const start=playerSource.indexOf(signature);
   assert.ok(start>=0,signature);
   return playerSource.slice(start,playerSource.indexOf("\n}",start)+2);
 };
 vm.runInContext([extract("async function play(fileId,"),extract("async function decideForPlay(")].join("\n"),context);
 const fileContext={source_ref:{import_id:ref.import_id}};
 const meta={fileContext,sharedOriginal:true};
 for(const first of [true,false]){
   const actual=first?meta:saved[0];
   await assert.rejects(context.play("9","Film",0,0,actual),e=>e===stop);
   await context.decideForPlay({fileContext,sharedOriginal:first,meta:saved.at(-1),preparation:{run:fn=>fn(null)},failPreparation:e=>assert.equal(e,stop)});
   assert.equal(Object.hasOwn(saved.at(-1),"sharedOriginal"),false);
 }
 assert.deepEqual(requests,["original","transcode"]);
 assert.equal(meta.sharedOriginal,true);
});

test("a missing viewer projection never sends an administrator to management before Play",async()=>{
 const fixture=harness(shareSource(path=>path.startsWith("/sharing/")?new Promise(()=>{}):
   reply({item:movie(ref,"Film"),files:[{file_id:"77",reference:{item:ref,file_id:"77"},duration_ms:90000}],delivery_status:"available"})));
 fixture.context.ME={is_admin:true};
 fixture.context.location.hash=fixture.h.href(ref);
 const view=fixture.h.view(1);
 await settle();
 assert.deepEqual(fixture.requests.filter(path=>path.startsWith("/sharing/")),[]);
 await view;
 assert.match(fixture.elements.get("shared-catalogue").innerHTML,/data-shared-play/);
});

test("the library page shows the assigned source and 4K cap with production labels",async()=>{
 const fixture=harness(shareSource(()=>reply({...ref,items:[movie(ref,"Film",{resolution:2160})],next_cursor:null}),
  [{...ref,effective:{},source_limits:{max_height:1080}}]));
 fixture.context.location.hash=fixture.h.href(ref,"library");
 await fixture.h.view(1);await settle();
 const grid=[...fixture.elements.values()].map(el=>el.innerHTML).join("");
 assert.match(grid,/4K → 1080p/);
 assert.match(grid,/shared-card-source[^>]*>Anna/);
 assert.equal(fixture.requests.filter(path=>path.includes("/items?")).length,1);
});


test("only accepted shared session delivery replaces opening quality and link demand",()=>{
 const {context:c}=harness();
 const opening={height:1080,fit:{delivered_kbps:12000,measured:true,link_kbps:18000,link_bound:true,original_kbps:44000},
   original:{height:2160},limits:{effective:{max_height:1080}},cinema:"Maya"};
 const p=c.PLAYER={paused:true,sharedPlan:opening,sessionId:"next",deliveredSelection:{sessionId:"next",selection:{height:720}}};
 let refreshed=0;
 c.updateStats=()=>refreshed++;
 const row={textContent:"1080p · 12 Mb/s"};
 c.document.getElementById=()=>({querySelector:()=>row});
 const script=(file,name)=>{
  const text=fs.readFileSync("crates/plurxd/src/web/player/"+file,"utf8");
  const start=text.indexOf("function "+name+"(");
  assert.ok(start>=0,name);
  return text.slice(start,text.indexOf("\n}",start)+2);
 };
 vm.runInContext(script("prepared-replacement.js","settlePlaybackControlAcknowledgement")+"\n"+
   script("menus.js","sharedDeliveryCommitted"),c);
 for(const [state,id] of [["aborted","next"],["committed","old"],["committed","next"]]){
  const acknowledgement={action_id:"step",state};
  p.preparedControlPending={actionId:"step",sessionId:id,sharedContext:{session_id:id}};
  p.controlAcknowledgements=[acknowledgement];
  c.settlePlaybackControlAcknowledgement(p,{acknowledgement:{...acknowledgement,action_id:"other"}});
  assert.equal(p.sharedPlan,opening);
  c.settlePlaybackControlAcknowledgement(p,{acknowledgement});
  c.settlePlaybackControlAcknowledgement(p,{acknowledgement});
  if(state==="aborted"||id==="old"){
    assert.equal(p.sharedPlan,opening);assert.equal(refreshed,0);continue;
  }
  assert.equal(p.fileContext,p.meta.fileContext);
  assert.equal(p.preparedControlPending,null);
  assert.equal(p.sharedPlan.height,720);
  assert.equal(row.textContent,"720p");
  assert.equal(p.sharedPlan.limits,opening.limits);
  assert.equal(p.sharedPlan.fit.original_kbps,44000);
  assert.equal(p.sharedPlan.fit.link_bound,null);
  assert.equal(c.sharedLinkLine(p.sharedPlan.fit),"18 Mb/s measured");
  assert.equal(refreshed,1);
 }
 c.document.getElementById=()=>null;
 p.deliveredSelection={sessionId:"old",selection:{height:1080}};
 c.sharedDeliveryCommitted(p);
 assert.equal(p.sharedPlan.height,null);
 assert.equal(refreshed,2);
});
