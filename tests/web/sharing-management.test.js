"use strict";
const fs=require("node:fs"),vm=require("node:vm"),assert=require("node:assert/strict"),{test}=require("node:test");
const source=fs.readFileSync("crates/plurxd/src/web/pages/sharing-management.js","utf8"),catalogue=fs.readFileSync("crates/plurxd/src/web/pages/shared-libraries.js","utf8");
const qrSource=fs.readFileSync("crates/plurxd/src/web/pages/qr-code.js","utf8")+"\n"+fs.readFileSync("crates/plurxd/src/web/pages/sharing-qr.js","utf8"),encoder=fs.readFileSync("crates/plurxd/src/web/vendor/qrcodegen.js","utf8"),decoder=fs.readFileSync("crates/plurxd/src/web/vendor/jsQR.js","utf8");
const id="11111111-1111-4111-8111-111111111111",server="22222222-2222-4222-8222-222222222222",epoch="33333333-3333-4333-8333-333333333333",claim="44444444-4444-4444-8444-444444444444",grant="55555555-5555-4555-8555-555555555555",large=9007199254740993n;
const endpoint={ipv4:"100.127.255.254",ipv6:"fd7a:115c:a1e0::1",ts_fqdn:"source.private.ts.net",port:8443n,spki_sha256:"a".repeat(64)};
function imported(){return {import:{id,source_server_id:server,catalogue_epoch:epoch,claim_id:claim,remote_grant_id:grant,source_name:"Source",state:"active",assignment_generation:large,lifecycle_generation:large,endpoint_generation:large,endpoints:[{...endpoint}]},pairing_code:"0123456789abcdef"};}
function exported(){return {grant:{id:grant,recipient_server_id:server,state:"pending",scope_generation:large,credential_generation:large,catalogue_generation:large,mutation_generation:large},recipient_name:"Recipient",invitation_id:id,claim_id:claim,library_ids:[large.toString()],pairing_code:"0123456789abcdef"};}
function stringify(v){return JSON.stringify(v,(_,x)=>typeof x==="bigint"?"__INTEGER"+x:x).replace(/"__INTEGER([0-9]+)"/g,"$1");}
function reply(v,status=200){return new Response(stringify(v),{status,headers:{"content-type":"application/json"}});}
function harness(fetcher=async()=>reply({updated:true})){
 const requests=[],element={innerHTML:"",replaceChildren(){this.innerHTML="";}},connectionElement={innerHTML:""};
 const c=vm.createContext({TextDecoder,TextEncoder,Uint8Array,URL,URLSearchParams,Response,AbortController,AUTH_GENERATION:1,PAGE_RENDER_GENERATION:1,TOKEN:"login-a",API:"/api/v1",location:{hash:"#/settings/sharing",origin:"https://b.example"},PLAYBACK_FILE_UUID:/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/,
  SETTINGS_DATA:{},SETTINGS_LOADED:new Set(),readAfterRequest:()=>({index:"",generation:1,epoch:0}),observeReadAfter(){},forgetReadAfter(){},clearLocalSession(){c.AUTH_GENERATION++;c.TOKEN=null;},
  esc:v=>String(v).replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll('"',"&quot;"),setHead:()=>"",setCard:v=>v,cardHead:()=>"",document:{getElementById(id){return id==="sharing-connection"?connectionElement:element;}},fetch:async(path,options)=>{requests.push({path,options});return fetcher(path,options,c);}});
 c.window=c;c.self=c;
 vm.runInContext(encoder+"\n"+decoder+"\n"+qrSource+"\n"+catalogue+"\n"+source+"\nthis.m={rename:sharingRenameImport,friendlyName:sharingFriendlyName,parse:sharingJSON,stringify:sharingJSONString,endpoint:sharingEndpoint,endpoints:sharingEndpoints,recovery:sharingRecoveryHTML,mainReload:sharingReload,matrix:sharingMatrix,assignments:sharingAssignments,cancel:sharingCancelInvitation,copyInvitation:sharingCopyInvitation,endpointEdit:sharingEndpointEdit,endpointCount:sharingEndpointCount,request:sharingRequest,read:sharingManagementRead,panel:sharingManagementPanel,capture:sharingCapture,retire:sharingRetire,route:sharingRouteChanged,open:sharingOpen,save:sharingSave,reload:sharingEditorReload,configure:sharingConfigureAddresses,back:sharingCloseEditor,select:sharingSelect,edit:sharingEdit,matrixEdit:sharingMatrixEdit,removeOutside:sharingRemoveOutside,work:sharingWork,paint:sharingPaint,qrMatrix:sharingQRMatrix,qrOlder:sharingQROlder,qrIcon:cinemaQRIconModules,clearInvitation:sharingClearInvitation,qrBegin:sharingQRBegin,qrFinish:sharingQRFinish,qrUpload:sharingQRUpload,qrExport:sharingQRExport,qrScan:sharingQRScan,state:()=>SHARING_MANAGEMENT};",c);
 const data={settings:{sharing_enabled:true},sharingImports:{imports:[imported()]},sharingExports:{exports:[exported()],next:null},sharingInvitations:{invitations:[]},sharingStatus:{listener:"ready",node_id:"node-a"}};
 c.m.panel(data);return {c,m:c.m,requests,element,connectionElement,data};
}
function ownedTimers(context){
 const pending=new Map();let next=0;
 context.setTimeout=(fn,delay)=>{const id=++next;pending.set(id,{fn,delay});return id;};context.clearTimeout=id=>pending.delete(id);
 return {pending,async run(id){const timer=pending.get(id);assert.ok(timer,"owned timer exists");pending.delete(id);return timer.fn();}};
}
function listReply(path){const rows=path==="/api/v1/sharing/imports"?{imports:[imported()]}:path==="/api/v1/sharing/exports"?{exports:[exported()],next:null}:path==="/api/v1/sharing/invitations"?{invitations:[]}:null;return rows&&reply(rows);}
async function settle(h){await new Promise(setImmediate);for(let i=0;i<50&&h.m.state()?.busy;i++)await new Promise(setImmediate);}
const manifestFetcher=async(path,options)=>options.method==="PUT"?reply({updated:true}):listReply(path)||reply({manifest:{revision:large,endpoints:[endpoint]}});
const firstCards=html=>html.split('id="sharing-invitations"')[0];
function readyStatus(now=Date.now()){return {node_id:"node-a",listener:"listening",host_setup:{state:"ready",tailscale_online:true,checked_at_ms:now},network_authorization:{configured:false,node_id:"node-a"}};}

test("sharing management parses and serializes exact wire integers without rounding Local or Source identities",()=>{
 const {m}=harness();const value=m.parse('{"generation":9007199254740993,"user":9223372036854775807,"library":"9007199254740993","zero":0,"ignored":1.5}');
 assert.equal(value.generation,large);assert.equal(value.user,9223372036854775807n);assert.equal(value.library,large.toString());
 assert.equal(m.stringify({expected_assignment_generation:value.generation,assignments:[{library_id:value.library,user_ids:[value.user,0n]}]}),'{"expected_assignment_generation":9007199254740993,"assignments":[{"library_id":"9007199254740993","user_ids":[9223372036854775807,0]}]}');
 for(const text of ['{"id":1,"id":2}','[01]','1 trailing','[1e999]','{"x":'+"[".repeat(34)+'0'+"]".repeat(34)+'}'])assert.throws(()=>m.parse(text));
 assert.throws(()=>m.stringify({id:9007199254740992}));assert.throws(()=>m.stringify({id:9223372036854775808n}));
});
test("sharing initial settings uses five bounded reads for connection and saved authorization while editors stay lazy",async()=>{
 const {m,requests}=harness(async(path)=>reply(path.endsWith("imports")?{imports:[imported()]}:path.endsWith("exports")?{exports:[exported()],next:null}:{}));
 await Promise.all([m.read("/sharing/status"),m.read("/sharing/imports"),m.read("/sharing/exports")]);assert.deepEqual(requests.map(r=>r.path),["/api/v1/sharing/status","/api/v1/sharing/imports","/api/v1/sharing/exports","/api/v1/sharing/endpoints","/api/v1/sharing/network-authorization"]);
 const settings=fs.readFileSync("crates/plurxd/src/web/pages/settings.js","utf8");assert.match(settings,/sharing:\{required:\["settings","sharingStatus","sharingImports","sharingExports","sharingInvitations"\],secondary:\["developerReadiness","sys"\]/);
});
test("pair approval requires an explicitly entered matching code and keeps exact mutation generation with no409 retry",async()=>{
 const {m,requests}=harness(async()=>reply({message:"stale"},409));await m.open("approve",0);m.edit("text","aaaaaaaaaaaaaaaa");await m.save();assert.equal(requests.length,0);
 await m.open("approve",0);m.edit("text","0123456789abcdef");await m.save();assert.equal(requests.length,1);assert.equal(requests[0].path,"/api/v1/sharing/exports/"+grant+"/approve");assert.equal(requests[0].options.method,"POST");assert.equal(requests[0].options.body,'{"expected_mutation_generation":9007199254740993,"pairing_code":"0123456789abcdef"}');assert.equal(m.state().editor.ready,false);
});
test("complete assignment matrix preserves outside scope groups and missing users until explicit removal",async()=>{
 const r=imported(),snapshot={state:"active",import_id:id,server_id:server,catalogue_epoch:epoch,lifecycle_generation:large,expected_assignment_generation:large,assignments:[{library_id:"7",user_ids:[large,9223372036854775807n]},{library_id:"8",user_ids:[0n]}]},scope={...snapshot,libraries:[{library_id:"8",name:"Source Movies",kind:"movies",anime:false}]};
 const {m,requests}=harness(async(path)=>reply(path==="/api/v1/sharing/imports"?{imports:[r]}:path.endsWith("/assignments")?snapshot:path.endsWith("/libraries")?scope:path==="/api/v1/users"?[{id:0n,username:"Current",is_admin:false}]:{updated:true}));
 await m.open("matrix",0);const e=m.state().editor;assert.equal(e.ready,true);assert.equal(e.matrix.libraries.length,2);assert.equal(e.matrix.viewers.length,3);
 e.library="8";m.matrixEdit(large.toString(),true);await m.save();const write=requests.find(r=>r.options.method==="PUT");assert.ok(write);const body=m.parse(write.options.body);assert.equal(body.expected_assignment_generation,large);assert.equal(body.assignments.find(g=>g.library_id==="7").user_ids[1],9223372036854775807n);
 e.library="7";m.removeOutside();assert.equal(e.matrix.groups.some(g=>g.library_id==="7"),false);
 assert.throws(()=>m.matrix({...snapshot,expected_assignment_generation:large+1n},scope,[],r));assert.throws(()=>m.matrix(snapshot,{...scope,libraries:[{library_id:"8",name:"😀".repeat(65),kind:"movies",anime:false}]},[],r));
});
test("endpoint edits validate private Tailnet fields before requests and save with exact revision",async()=>{
 const {m,requests}=harness(async(path)=>reply(path.endsWith("/endpoints")?{manifest:{revision:large,endpoints:[endpoint]}}:{updated:true}));
 await m.open("manifest");await m.save();const write=requests.find(r=>r.options.method==="PUT");assert.ok(write);assert.equal(m.parse(write.options.body).expected_revision,large);
 for(const patch of [{ipv4:"127.0.0.1"},{ipv4:"100.128.0.1"},{ipv4:"100.064.0.1"},{ipv6:"2001:db8::1"},{ipv6:"fd7a:115c:a1e0::1::2"},{ts_fqdn:"source.ts.net"},{ts_fqdn:"source.other.example"},{port:65536n},{spki_sha256:"A".repeat(64)}])assert.throws(()=>m.endpoint({...endpoint,...patch}));
 assert.throws(()=>m.endpoints([]));assert.equal(m.endpoints(Array(30).fill(endpoint)).length,30);assert.equal(m.endpoint(endpoint).ipv4,"100.127.255.254");
});
test("current401 and403 retire secrets before oversized response bodies while old account responses cannot retire new drafts",async()=>{
 for(const status of [401,403]){
  const {m,c,element}=harness(async()=>new Response("x".repeat(131073),{status}));await m.open("import");m.edit("text","cinema-share-v1:secret");const editor=m.state().editor;m.state().invitation={id,invitation:"cinema-share-v1:other"};
  await assert.rejects(m.request("/sharing/status"));assert.equal(m.state(),null);assert.equal(editor.text,"");assert.equal(element.innerHTML,"");if(status===403)assert.equal(c.TOKEN,"login-a");
 }
 let release;const gate=new Promise(resolve=>release=resolve);const h=harness(async()=>{await gate;return new Response("",{status:403});});const pending=h.m.request("/sharing/status");h.c.AUTH_GENERATION=2;h.c.TOKEN="login-b";h.m.retire();h.m.panel({settings:{sharing_enabled:true},sharingImports:{imports:[imported()]},sharingExports:{exports:[exported()],next:null},sharingInvitations:{invitations:[]},sharingStatus:{}});await h.m.open("import");h.m.edit("text","cinema-share-v1:newsecret");release();await assert.rejects(pending);assert.equal(h.m.state().editor.text,"cinema-share-v1:newsecret");
});
test("page leave and late edit responses cannot restore retired secrets or overwrite a newer draft",async()=>{
 let release;const gate=new Promise(resolve=>release=resolve);const h=harness(async(path)=>{if(path==="/api/v1/sharing/endpoints")return reply({manifest:{revision:1n,endpoints:[endpoint]}});await gate;return reply({id,invitation:"cinema-share-v1:returned",expires_at_ms:1n});});
 h.m.state().editor={mode:"invite",libraries:[],selected:["7"],revision:0,ready:true,busy:false,error:""};const pending=h.m.save();h.c.location.hash="#/";h.m.route();release();await pending;assert.equal(h.m.state(),null);
 let finish;const delay=new Promise(resolve=>finish=resolve);const newer=harness(async()=>{await delay;return reply({manifest:{revision:large,endpoints:[endpoint]}});});const opening=newer.m.open("manifest");newer.m.state().editor.revision++;finish();await opening;assert.equal(newer.m.state().editor.ready,false);assert.equal(newer.m.state().busy,false);
});
test("bounded management bodies refuse oversized mutation and complete reads without partial publish",async()=>{
 const h=harness();await assert.rejects(h.m.request("/sharing/imports",{method:"POST",body:{invitation:"x".repeat(131073)}}));assert.equal(h.requests.length,0);
 const big=harness(async()=>new Response("x".repeat(131073)));await assert.rejects(big.m.request("/sharing/status"));
 const invalid=harness(async()=>new Response(new Uint8Array([0xff])));await assert.rejects(invalid.m.request("/sharing/status"));
});

test("actual invitation import repair rotation cancellation and disconnect requests preserve complete authority",async()=>{
 const made="cinema-share-v1:generated",input="cinema-share-v1:input";
 const h=harness(async(path,options)=>{
  if(options.method==="GET"&&listReply(path))return listReply(path);
  if(path==="/api/v1/sharing/status")return reply({listener:"listening",node_id:"node-a"});
  if(path==="/api/v1/libraries")return reply([{id:large,name:"Movies",kind:"movies"}]);
  if(path==="/api/v1/sharing/endpoints")return reply({manifest:{revision:1n,endpoints:[endpoint]}});
  if(path==="/api/v1/sharing/invitations"&&options.method==="POST")return reply({id,invitation:made,expires_at_ms:large});
  if(path.includes("/invitations/"))return reply({cancelled:true});
  if(path.endsWith("/re-pair")||path.endsWith("/rotate")||(path==="/api/v1/sharing/imports"&&options.method==="POST"))return reply(imported());
  return reply({disabled:true,revoked:true});
 });
 await h.m.open("invite");h.m.select(0,true);await h.m.save();assert.equal(h.m.state().invitation.invitation,made);assert.equal(h.m.parse(h.requests.find(r=>r.options.method==="POST").options.body).library_ids[0],large.toString());await h.m.cancel();assert.equal(h.m.state().invitation,null);
 const saved={rotate:"Credential replaced.",disconnect:"Share deleted.",revoke:"Share deleted."};
 for(const mode of ["import","repair","rotate","disconnect","revoke"]){
  await h.m.open(mode,0);if(mode==="import"||mode==="repair")h.m.edit("text",input);const editor=h.m.state().editor;await h.m.save();await settle(h);assert.equal(editor.saved,true,mode);
  if(saved[mode]){assert.equal(h.m.state().editor,null,mode);assert.equal(h.m.state().flash,saved[mode],mode);}
 }
 const repair=h.requests.find(r=>r.path.endsWith("/re-pair"));assert.equal(h.m.parse(repair.options.body).expected_lifecycle_generation,large);
 assert.equal(h.requests.find(r=>r.path.endsWith("/rotate")).options.body,"{}");assert.equal(h.requests.filter(r=>r.options.method==="DELETE").length,3);
 assert.equal(h.requests.filter(r=>r.path==="/api/v1/sharing/status").length,3,"each closing save reloads once");
});
test("fresh paginated export scope retains missing libraries and uses only the newest mutation generation",async()=>{
 const fresh=exported();fresh.grant.state="active";fresh.grant.mutation_generation=large+1n;fresh.library_ids=["7",large.toString()];
 const h=harness(async(path)=>reply(path==="/api/v1/libraries"?[{id:large,name:"Movies",kind:"movies"}]:path==="/api/v1/sharing/exports"?{exports:[fresh],next:null}:{updated:true}));
 await h.m.open("scope",0);assert.equal(h.m.state().editor.ready,true);assert.equal(h.m.state().editor.libraries.length,2);assert.equal(h.m.state().editor.selected.includes("7"),true);
 await h.m.save();const write=h.requests.find(r=>r.options.method==="PUT"),body=h.m.parse(write.options.body);assert.equal(body.expected_mutation_generation,large+1n);assert.equal(body.library_ids.includes("7"),true);assert.equal(h.requests.some(r=>r.path==="/api/v1/sharing/exports/"+grant),false);
});
test("missing matrix scope and failed endpoint read never create an empty replacement or revision zero",async()=>{
 for(const mode of ["matrix","manifest"]){const h=harness(async(path)=>reply(path==="/api/v1/sharing/imports"?{imports:[imported()]}:{message:"unavailable"},path==="/api/v1/sharing/imports"?200:503));await h.m.open(mode,0);assert.equal(h.m.state().editor.ready,false);await h.m.save();assert.equal(h.requests.some(r=>r.options.method!=="GET"),false);}
});
test("route closure and account change during streamed response fail closed and cancel the reader",async()=>{
 const h=harness();for(const path of ["https://source/files","/sharing/imports/7/assignments","/sharing/imports/"+id+"/../rotate","/sharing/imports/"+id+"?token=secret","/sharing/exports?after="+id+"&x=1"])await assert.rejects(h.m.request(path));assert.equal(h.requests.length,0);
 let release,cancelled=false;const gate=new Promise(resolve=>release=resolve);const stale=harness(async()=>new Response(new ReadableStream({async pull(controller){await gate;controller.enqueue(new TextEncoder().encode('{"updated":true}'));},cancel(){cancelled=true;}})));const pending=stale.m.request("/sharing/status");await Promise.resolve();stale.c.TOKEN="login-b";release();await assert.rejects(pending);assert.equal(cancelled,true);
});

test("complete4096 actual Local library DTOs with paths remain within the bounded editor read",async()=>{
 const libraries=Array.from({length:4096},(_,i)=>({id:large+BigInt(i),name:"Movies "+i,kind:"movies",paths:Array.from({length:8},(_,j)=>"/library/"+i+"/"+j),anime:false,created_at:large,scan_interval_mins:0n,refresh_interval_mins:0n,last_scan_at:null,last_refresh_at:null}));
 const wire=stringify(libraries);assert.ok(Buffer.byteLength(wire)<4194304);
 const h=harness(async(path)=>reply(path==="/api/v1/sharing/endpoints"?{manifest:{revision:1n,endpoints:[endpoint]}}:libraries));await h.m.open("invite");const e=h.m.state().editor;assert.equal(e.ready,true);assert.equal(e.libraries.length,4096);assert.equal(e.libraries[4095].library_id,(large+4095n).toString());h.m.select(4095,true);assert.equal(e.selected[0],(large+4095n).toString());
});
test("sharing node card reports orphaned playback recovery without inventing state",()=>{
 const {m,data}=harness();
 const base={...data};
 assert.doesNotMatch(m.panel({...base,sharingStatus:{listener:"ready"}}),/Playback recovery/);
 const html=m.panel({...base,sharingStatus:{listener:"ready",receiver_recovery:{last_scan_at_ms:null,in_flight:[id],retired_total:3n,stranded:[{incarnation_id:id,reason:"dispatch_unknown",observed_at_ms:1}]}}});
 assert.match(html,/Playback recovery: not yet scanned · 3 retired · 1 in progress · 1 stranded/);
 assert.match(html,new RegExp(id+": dispatch unknown"));
 assert.doesNotMatch(m.recovery({receiver_recovery:{last_scan_at_ms:5,in_flight:[],retired_total:0,stranded:[]}}),/<ul>/);
});

test("invitation address setup preserves selected libraries and never posts until configured",async()=>{
 let manifest=null;const h=harness(async(path,options)=>{
  if(path==="/api/v1/libraries")return reply([{id:large,name:"Movies",kind:"movies"}]);
  if(path==="/api/v1/sharing/endpoints"&&options.method==="GET")return reply({manifest});
  if(path==="/api/v1/sharing/endpoints"&&options.method==="PUT"){const body=h.m.parse(options.body);assert.equal(body.expected_revision,0n);manifest={revision:1n,endpoints:body.endpoints};return reply({updated:true});}
  return reply({id,invitation:"cinema-share-v1:created",expires_at_ms:large});
 });
 await h.m.open("invite");h.m.select(0,true);assert.match(h.element.innerHTML,/Configure this Cinema’s addresses/);await h.m.save();assert.equal(h.requests.some(r=>r.options.method==="POST"),false);
 await h.m.configure();assert.equal(h.m.state().editor.endpoints[0].port,32443n);assert.match(h.element.innerHTML,/Saving addresses does not check connectivity/);
 for(const [key,value] of Object.entries(endpoint))h.m.endpointEdit(0,key,typeof value==="bigint"?value.toString():value);
 await h.m.save();assert.equal(h.m.state().editor.saved,true);await h.m.back();assert.equal(h.m.state().editor.selected[0],large.toString());assert.equal(h.m.state().editor.needsEndpoints,false);assert.equal(h.requests.some(r=>r.options.method==="POST"),false);
 await h.m.save();assert.equal(h.m.state().invitation.invitation,"cinema-share-v1:created");assert.equal(h.requests.filter(r=>r.options.method==="POST").length,1);
});
test("missing-manifest invitation conflict offers setup without replay or losing draft",async()=>{
 const h=harness(async(path,options)=>path==="/api/v1/libraries"?reply([{id:large,name:"Movies",kind:"movies"}]):path==="/api/v1/sharing/endpoints"?reply({manifest:{revision:1n,endpoints:[endpoint]}}):reply({code:"sharing_endpoints_unavailable",message:"sharing endpoints unavailable"},409));
 await h.m.open("invite");h.m.select(0,true);await h.m.save();assert.equal(h.m.state().editor.ready,false);assert.equal(h.m.state().editor.needsEndpoints,true);assert.match(h.element.innerHTML,/Configure this Cinema’s addresses/);assert.match(h.element.innerHTML,/selected libraries are kept/);
 await h.m.configure();await h.m.back();assert.equal(h.m.state().editor.selected[0],large.toString());assert.equal(h.requests.filter(r=>r.options.method==="POST").length,1);
 await h.m.reload();assert.equal(h.m.state().editor.selected[0],large.toString());assert.equal(h.requests.filter(r=>r.options.method==="POST").length,1);
});

test("Sharing requirements distinguish missing addresses and observed TLS from unverified host network",async()=>{
 const h=harness(async(path)=>reply(path==="/api/v1/sharing/endpoints"?{manifest:null}:{listener:"listening",certificate:{spki_sha256:endpoint.spki_sha256,expires_at_ms:large},serve:"unknown"}));
 const status=await h.m.read("/sharing/status");const html=h.m.panel({...h.data,sharingStatus:status});
 assert.match(html,/Sharing listener on this server: listening/);assert.match(html,/Cinema gateway addresses: Missing/);assert.match(html,new RegExp("sharing certificate pin: <code>"+endpoint.spki_sha256+"</code>"));
 assert.doesNotMatch(html,/Tailscale is installed|Network ready|Sharing is ready/);assert.equal(h.requests.some(r=>r.options.method!=="GET"),false);
 const unavailable=harness(async(path)=>reply(path==="/api/v1/sharing/endpoints"?{message:"unavailable"}:{listener:"listening"},path==="/api/v1/sharing/endpoints"?503:200));const unknown=await unavailable.m.read("/sharing/status");const page=unavailable.m.panel({...unavailable.data,sharingStatus:unknown});
 assert.match(page,/address information could not be read/);assert.doesNotMatch(page,/Cinema gateway addresses: Missing/);
});

test("confirmed Cinema address save refreshes requirements and failed latest read becomes unknown without replay",async()=>{
 let manifest=null,failRead=false;const h=harness(async(path,options)=>{
  if(path==="/api/v1/sharing/endpoints"){
   if(options.method==="PUT"){manifest={revision:1n,endpoints:[endpoint]};return reply({updated:true});}
   return failRead?reply({message:"unavailable"},503):reply({manifest});
  }
  return listReply(path)||reply({listener:"listening"});
 });
 await h.m.mainReload();assert.match(h.element.innerHTML,/Cinema gateway addresses: Missing/);
 await h.m.open("manifest");for(const [key,value] of Object.entries(endpoint))h.m.endpointEdit(0,key,typeof value==="bigint"?value.toString():value);await h.m.save();await h.m.back();assert.match(h.element.innerHTML,/Cinema gateway addresses: Configured/);
 failRead=true;await h.m.mainReload();assert.match(h.element.innerHTML,/address information could not be read/);assert.doesNotMatch(h.element.innerHTML,/Cinema gateway addresses: Configured/);assert.equal(h.requests.filter(r=>r.options.method==="PUT").length,1);
 failRead=false;await h.m.open("manifest");failRead=true;await h.m.save();assert.equal(h.m.state().editor.saved,true);assert.match(h.m.state().editor.error,/Addresses were saved/);await h.m.save();assert.equal(h.requests.filter(r=>r.options.method==="PUT").length,2);await h.m.back();assert.match(h.element.innerHTML,/address information could not be read/);
});


test("endpoint setup explains tailnet suffix and node key mistakes and saves corrected machine details",async()=>{
 for(const mode of ["manifest","endpoints"]){
  const h=harness(manifestFetcher);
  await h.m.open(mode,0);
  // The endpoints editor renders inside its row; see the editor visibility test below.
  if(mode==="manifest"){
   assert.match(h.element.innerHTML,/Machine name/);
   assert.match(h.element.innerHTML,/Cinema joins the two names automatically/);
   assert.match(h.element.innerHTML,/Enable MagicDNS in Tailscale/);
   assert.match(h.element.innerHTML,/Tailscale’s Node key is a different key/);
  }
  h.m.endpointEdit(0,"ts_fqdn","tail123abc.ts.net");
  h.m.endpointEdit(0,"spki_sha256","nodekey:"+"b".repeat(64));
  await h.m.save();
  assert.match(h.m.state().editor.error,/That is the tailnet DNS name/);
  assert.match(h.m.state().editor.error,/cinema.tail123abc.ts.net/);
  assert.equal(h.m.state().editor.ready,true);
  assert.equal(h.requests.some(r=>r.options.method==="PUT"),false);
  h.m.endpointEdit(0,"ts_fqdn","cinema.tail123abc.ts.net");await h.m.save();
  assert.match(h.m.state().editor.error,/That is a Tailscale node key/);
  assert.match(h.m.state().editor.error,/Before connecting Cinemas/);
  assert.equal(h.requests.some(r=>r.options.method==="PUT"),false);
  h.m.endpointEdit(0,"spki_sha256","b".repeat(64));await h.m.save();
  const writes=h.requests.filter(r=>r.options.method==="PUT");assert.equal(writes.length,1);
  const body=h.m.parse(writes[0].options.body);
  assert.equal(body.endpoints[0].ts_fqdn,"cinema.tail123abc.ts.net");
  assert.equal(body.endpoints[0].spki_sha256,"b".repeat(64));
  if(mode==="manifest"){assert.equal(h.m.state().editor.saved,true);assert.doesNotMatch(h.element.innerHTML,/role="alert"/);}
  else{assert.equal(h.m.state().editor,null);assert.equal(h.m.state().flash,"Source addresses saved. Connectivity has not been tested.");}
  await settle(h);
 }
});


test("separate Tailscale machine and tailnet fields compose the wire name without losing endpoint drafts",async()=>{
 for(const mode of ["manifest","endpoints"]){
  const h=harness(manifestFetcher);
  await h.m.open(mode,0);
  if(mode==="manifest"){
   assert.match(h.element.innerHTML,/value="source"[^>]*oninput="sharingEndpointEdit\(0,'machine_name'/);
   assert.match(h.element.innerHTML,/value="private.ts.net"[^>]*oninput="sharingEndpointEdit\(0,'tailnet_dns_name'/);
   assert.doesNotMatch(h.element.innerHTML,/oninput="sharingEndpointEdit\(0,'ts_fqdn'/);
  }
  h.m.endpointEdit(0,"machine_name","");h.m.endpointEdit(0,"tailnet_dns_name","tail123abc.ts.net");
  await h.m.save();assert.match(h.m.state().editor.error,/Copy just the Machine name/);
  if(mode==="manifest")assert.match(h.element.innerHTML,/value="tail123abc.ts.net"/);
  assert.equal(h.requests.some(r=>r.options.method==="PUT"),false);
  h.m.endpointEdit(0,"machine_name","cinema.tail123abc.ts.net");await h.m.save();
  assert.match(h.m.state().editor.error,/Copy just the Machine name/);
  h.m.endpointEdit(0,"machine_name"," Cinema ");h.m.endpointEdit(0,"tailnet_dns_name","cinema.tail123abc.ts.net");await h.m.save();
  assert.match(h.m.state().editor.error,/Copy the Tailnet DNS name/);
  h.m.endpointEdit(0,"tailnet_dns_name"," Tail123abc.ts.net. ");
  assert.equal(h.m.state().editor.endpoints[0].ts_fqdn,"cinema.tail123abc.ts.net");
  await h.m.save();
  const writes=h.requests.filter(r=>r.options.method==="PUT");assert.equal(writes.length,1);
  const wire=h.m.parse(writes[0].options.body).endpoints[0];
  assert.equal(wire.ts_fqdn,"cinema.tail123abc.ts.net");
  assert.equal(wire.ipv4,endpoint.ipv4);assert.equal(wire.spki_sha256,endpoint.spki_sha256);
  assert.equal(Object.hasOwn(wire,"dns_parts"),false);
  if(mode==="manifest"){assert.equal(h.m.state().editor.saved,true);assert.doesNotMatch(h.element.innerHTML,/role="alert"/);}
  else assert.equal(h.m.state().editor,null);
  await settle(h);
 }
});


test("Save confirms manually entered Cinema pins without a separate checkbox or mutation retry",async()=>{
 for(const mode of ["manifest","endpoints"]){
  const h=harness(async(path,options)=>options.method==="PUT"?reply({message:"stale"},409):listReply(path)||reply({manifest:{revision:large,endpoints:[endpoint]}}));
  await h.m.open(mode,0);
  if(mode==="manifest"){assert.doesNotMatch(h.element.innerHTML,/<input type="checkbox"/);assert.match(h.element.innerHTML,/Saving trusts the Cinema certificate pins entered above/);}
  h.m.endpointEdit(0,"spki_sha256","c".repeat(64));
  assert.equal(h.requests.some(r=>r.options.method==="PUT"),false);
  await h.m.save();
  const writes=h.requests.filter(r=>r.options.method==="PUT");assert.equal(writes.length,1);
  const body=h.m.parse(writes[0].options.body);
  assert.equal(body.endpoints[0].spki_sha256,"c".repeat(64));
  if(mode==="endpoints")assert.equal(body.confirm_new_pins,true);
  assert.equal(h.m.state().editor.ready,false);
  await h.m.save();assert.equal(h.requests.filter(r=>r.options.method==="PUT").length,1);
 }
});


test("first local endpoint uses the observed Cinema pin automatically without replacing other machines pins",async()=>{
 const localPin="d".repeat(64);
 const h=harness(async(path,options)=>reply(options.method==="PUT"?{updated:true}:path.endsWith("/imports")?{imports:[imported()]}:{manifest:null}));
 h.m.state().status={certificate:{spki_sha256:localPin}};
 await h.m.open("manifest");
 assert.equal(h.m.state().editor.endpoints[0].spki_sha256,localPin);
 assert.match(h.element.innerHTML,/Filled automatically from the Cinema serving this page/);
 for(const [key,value] of Object.entries({ipv4:endpoint.ipv4,machine_name:"cinema",tailnet_dns_name:"tail123abc.ts.net"}))h.m.endpointEdit(0,key,value);
 await h.m.save();
 const body=h.m.parse(h.requests.find(r=>r.options.method==="PUT").options.body);
 assert.equal(body.endpoints[0].spki_sha256,localPin);
 assert.equal(Object.hasOwn(body.endpoints[0],"pin_from_this_node"),false);
 await h.m.open("manifest");h.m.endpointCount(true);
 assert.equal(h.m.state().editor.endpoints[1].spki_sha256,"");
 h.m.endpointEdit(0,"spki_sha256","e".repeat(64));h.m.endpointCount(false,1);
 assert.equal(h.m.state().editor.endpoints[0].spki_sha256,"e".repeat(64));
 assert.doesNotMatch(h.element.innerHTML,/Filled automatically/);
 await h.m.open("endpoints",0);
 assert.equal(h.m.state().editor.endpoints[0].spki_sha256,endpoint.spki_sha256);
 const existing=harness(async()=>reply({manifest:{revision:large,endpoints:[endpoint]}}));
 existing.m.state().status={certificate:{spki_sha256:localPin}};await existing.m.open("manifest");
 assert.equal(existing.m.state().editor.endpoints[0].spki_sha256,endpoint.spki_sha256);
 for(const certificate of [undefined,{spki_sha256:"invalid"}]){
  const unavailable=harness(async()=>reply({manifest:null}));unavailable.m.state().status={certificate};await unavailable.m.open("manifest");
  assert.equal(unavailable.m.state().editor.endpoints[0].spki_sha256,"");
  assert.doesNotMatch(unavailable.element.innerHTML,/Filled automatically/);
 }
});


test("endpoint save feedback stays beside Save through pending success validation and uncertain results",async()=>{
 {
  let release;const gate=new Promise(resolve=>release=resolve);
  const h=harness(async(path,options)=>{
   if(options.method==="PUT"){await gate;return reply({updated:true});}
   return listReply(path)||reply({manifest:{revision:large,endpoints:[endpoint]}});
  });
  let focused=0;h.element.focus=()=>focused++;
  await h.m.open("manifest");const pending=h.m.save();
  assert.match(h.element.innerHTML,/>Saving…<\/button>/);
  assert.ok(h.element.innerHTML.indexOf("sharing-editor-feedback")>h.element.innerHTML.indexOf("</fieldset>"));
  assert.doesNotMatch(h.element.innerHTML,/Addresses saved/);
  release();await pending;
  assert.match(h.element.innerHTML,/>Addresses saved. Connectivity has not been tested./);
  assert.match(h.element.innerHTML,/>Saved<\/button>/);assert.match(h.element.innerHTML,/>Edit addresses<\/button>/);assert.match(h.element.innerHTML,/>Done<\/button>/);
  assert.equal(focused,1);
  await h.m.reload();assert.doesNotMatch(h.element.innerHTML,/Addresses saved/);
  h.m.endpointEdit(0,"ipv4","bad");await h.m.save();
  assert.match(h.element.innerHTML,/Addresses not saved. IPv4/);
  assert.ok(h.element.innerHTML.indexOf('role="alert"')>h.element.innerHTML.indexOf("</fieldset>"));
 }
 {
  // Saved Source addresses close their editor; the page then reloads once.
  let release;const gate=new Promise(resolve=>release=resolve);
  const h=harness(async(path,options)=>{
   if(options.method==="PUT"){await gate;return reply({updated:true});}
   return listReply(path)||reply({manifest:{revision:large,endpoints:[endpoint]}});
  });
  await h.m.open("endpoints",0);const editor=h.m.state().editor,pending=h.m.save();
  assert.equal(editor.busy,true);assert.equal(editor.action,"save");assert.equal(editor.saved,undefined===editor.saved?undefined:false);
  release();await pending;await settle(h);
  assert.equal(h.m.state().editor,null);assert.equal(editor.saved,true);assert.match(h.element.innerHTML,/Source addresses saved. Connectivity has not been tested./);
  assert.equal(h.requests.filter(r=>r.options.method==="PUT").length,1);assert.equal(h.requests.filter(r=>r.path==="/api/v1/sharing/status").length,1);
 }
 const unknown=harness(async(path,options)=>{
  if(options.method==="PUT")throw new Error("Connection lost");
  return reply({manifest:{revision:large,endpoints:[endpoint]}});
 });
 await unknown.m.open("manifest");await unknown.m.save();
 assert.match(unknown.element.innerHTML,/Save not confirmed. Connection lost/);
 assert.doesNotMatch(unknown.element.innerHTML,/Addresses saved/);
 assert.equal(unknown.m.state().editor.ready,false);
});

test("creating an invitation immediately displays its secret and next step without pressing Back",async()=>{
 const secret="cinema-share-v1:visible-result";
 const h=harness(async(path,options)=>reply(path==="/api/v1/libraries"?[{id:large,name:"Movies",kind:"movies"}]:path==="/api/v1/sharing/endpoints"?{manifest:{revision:1n,endpoints:[endpoint]}}:{id,invitation:secret,expires_at_ms:large}));
 let focused=0;h.element.focus=()=>focused++;
 await h.m.open("invite");h.m.select(0,true);await h.m.save();
 assert.match(h.element.innerHTML,/Invitation created/);
 assert.match(h.element.innerHTML,new RegExp(secret));
 assert.match(h.element.innerHTML,/other Cinema/);
 assert.match(h.element.innerHTML,/Accept invitation/);
 assert.equal(h.m.state().editor,null);
 assert.equal(focused,1);
 assert.equal(h.requests.filter(r=>r.options.method==="POST").length,1);
});


test("invitation creation shows pending and failed results by Create and never retries a failed POST",async()=>{
 let release;const gate=new Promise(resolve=>release=resolve);
 const h=harness(async(path,options)=>{
  if(path==="/api/v1/libraries")return reply([{id:large,name:"Movies",kind:"movies"}]);
  if(path==="/api/v1/sharing/endpoints")return reply({manifest:{revision:1n,endpoints:[endpoint]}});
  await gate;return reply({message:"Sharing service unavailable"},503);
 });
 let focused=0;h.element.focus=()=>focused++;
 await h.m.open("invite");await h.m.save();
 assert.match(h.element.innerHTML,/Invitation not created. Select at least one library/);
 assert.equal(h.requests.some(r=>r.options.method==="POST"),false);
 h.m.select(0,true);const pending=h.m.save();
 assert.match(h.element.innerHTML,/>Creating…<\/button>/);
 assert.match(h.element.innerHTML,/Creating invitation…/);
 assert.doesNotMatch(h.element.innerHTML,/Select at least one library/);
 assert.ok(h.element.innerHTML.indexOf("sharing-editor-feedback")>h.element.innerHTML.indexOf("</label>"));
 release();await pending;
 assert.match(h.element.innerHTML,/Invitation creation not confirmed. Sharing service unavailable/);
 assert.ok(h.element.innerHTML.indexOf('role="alert"')>h.element.innerHTML.indexOf("</label>"));
 assert.equal(h.m.state().invitation,null);assert.equal(h.m.state().editor.ready,false);
 assert.equal(focused,2);
 await h.m.save();assert.equal(h.requests.filter(r=>r.options.method==="POST").length,1);
});


test("invitation copy confirms the exact secret or offers manual selection without restoring retired state",async()=>{
 const h=harness();const secret="cinema-share-v1:copy-me";h.m.state().invitation={id,invitation:secret};
 let copied,selected=0;h.c.navigator={clipboard:{writeText:async text=>{copied=text;}}};h.element.select=()=>selected++;
 await h.m.copyInvitation();assert.equal(copied,secret);assert.match(h.element.innerHTML,/Invitation copied/);assert.equal(selected,0);
 h.c.navigator={};await h.m.copyInvitation();assert.match(h.element.innerHTML,/Automatic copy is unavailable/);assert.equal(selected,1);
 let release;const gate=new Promise(resolve=>release=resolve);h.c.navigator={clipboard:{writeText:async()=>gate}};
 const pending=h.m.copyInvitation();h.m.retire();release();await pending;assert.equal(h.element.innerHTML,"");assert.equal(h.m.state(),null);
});

test("sharing QR codes round trip the exact invitation including maximum capacity and retain a quiet zone",()=>{
 const h=harness();
 for(const prefix of ["cinema-share-v1:","cinema-connect-v1:"]){
  for(const length of [120,1300,2331,2332,2953]){
   const text=prefix+"a".repeat(length-prefix.length),qr=h.m.qrMatrix(text),scale=4,width=(qr.size+8)*scale,pixels=new Uint8ClampedArray(width*width*4).fill(255);
   for(let y=0;y<qr.size;y++)for(let x=0;x<qr.size;x++)if(qr.getModule(x,y))for(let dy=0;dy<scale;dy++)for(let dx=0;dx<scale;dx++){
    const offset=(((y+4)*scale+dy)*width+(x+4)*scale+dx)*4;pixels[offset]=pixels[offset+1]=pixels[offset+2]=0;
   }
   assert.equal(h.c.jsQR(pixels,width,width).data,text);
  }
  assert.throws(()=>h.m.qrMatrix(prefix+"x".repeat(2953)),/too large/);
  assert.throws(()=>h.m.qrMatrix(prefix+"abc\n"),/valid Cinema invitation/);
 }
 assert.throws(()=>h.m.qrMatrix("https://other.example/"),/valid Cinema invitation/);
});
// tests/sharing/protocol-cases.json `invitation_qr`: the rows Swift and Kotlin read too, and Rust ties to the server's encoding.
test("a scanned compact QR code restores the exact invitation text",async()=>{
 const F=JSON.parse(fs.readFileSync("tests/sharing/protocol-cases.json","utf8")).invitation_qr,h=harness();h.c.btoa=btoa;await h.m.open("import");
 const scan=text=>{h.m.state().editor.error="";h.m.qrFinish(h.m.qrBegin(),text);return h.m.state().editor;};
 const vm1="cinema-connect-v1:AAAA",refused=text=>{assert.equal(scan(vm1).text,vm1);const e=scan(text);assert.match(e.error,/not a Cinema/);assert.equal(e.text,vm1);};
 for(const row of F.accepted){
  const qr=h.c.qrcodegen.QrCode.encodeBinary(Array.from(new TextEncoder().encode(row.qr)),h.c.qrcodegen.QrCode.Ecc.MEDIUM),width=(qr.size+8)*4,pixels=new Uint8ClampedArray(width*width*4).fill(255);
  for(let y=0;y<width;y++)for(let x=0;x<width;x++)if(qr.getModule((x>>2)-4,(y>>2)-4))pixels.fill(0,(y*width+x)*4,(y*width+x)*4+3);
  const read=h.c.jsQR(pixels,width,width).data;assert.equal(read,row.qr,row.id);
  const e=scan(read);assert.equal(e.text,row.invitation,row.id);assert.equal(e.error,"");
  assert.equal(scan(row.invitation).text,row.invitation,row.id);
 }
 for(const row of F.refused)refused(row.qr);
 const sized=length=>{const [head,tail]=F.accepted[0].qr.split("\n");return head.slice(0,-1)+" ".repeat(length-F.accepted[0].qr.length)+"}\n"+tail;};
 assert.match(scan(sized(2953)).text,/^cinema-connect-v1:/);assert.equal(h.m.state().editor.error,"");refused(sized(2954));
 // Only a scan reads the compact form: pasted text and every request stay v1.
 const before=h.requests.length;h.m.edit("text",F.accepted[0].qr);await h.m.save();assert.equal(h.requests.length,before);assert.match(h.m.state().editor.error,/valid Cinema invitation/);
});
// `invitation_qr.packed`: the small form a server draws. Rust ties each row to what it packs; every scanner restores `scanned`.
test("a packed QR code still decodes with the Cinema icon on it and restores the invitation",async()=>{
 const F=JSON.parse(fs.readFileSync("tests/sharing/protocol-cases.json","utf8")).invitation_qr.packed,h=harness();h.c.btoa=btoa;await h.m.open("import");
 const scan=text=>{h.m.state().editor.error="";h.m.qrFinish(h.m.qrBegin(),text);return h.m.state().editor;};
 for(const row of F.accepted){
  for(const cover of [0,255]){
   const qr=h.m.qrMatrix(row.qr),icon=h.m.qrIcon(qr.size),first=(qr.size-icon)/2,width=(qr.size+8)*4,pixels=new Uint8ClampedArray(width*width*4).fill(255);
   assert.equal(icon%2,1);assert.ok(icon<=qr.size/5+1);
   for(let y=0;y<width;y++)for(let x=0;x<width;x++){const mx=(x>>2)-4,my=(y>>2)-4,covered=mx>=first&&mx<first+icon&&my>=first&&my<first+icon;pixels.fill(covered?cover:qr.getModule(mx,my)?0:255,(y*width+x)*4,(y*width+x)*4+3);}
   assert.equal(h.c.jsQR(pixels,width,width)?.data,row.qr,row.id);
  }
  const e=scan(row.qr);assert.equal(e.text,row.scanned,row.id);assert.equal(e.error,"");
 }
 for(const row of F.refused){scan("cinema-connect-v1:AAAA");const e=scan(row.qr);assert.match(e.error,/not a Cinema/,row.id);assert.equal(e.text,"cinema-connect-v1:AAAA");}
 const four=F.accepted.find(row=>row.id==="four-nodes");assert.equal(h.m.qrMatrix(four.qr).size+8,101);assert.ok(h.m.qrMatrix(four.invitation.slice(0,2777)).size+8>=181);
});
test("a created invitation shows the small branded code, offers the older one and forgets both",()=>{
 const row=JSON.parse(fs.readFileSync("tests/sharing/protocol-cases.json","utf8")).invitation_qr.packed.accepted.find(r=>r.id==="four-nodes"),h=harness();h.c.btoa=btoa;
 let arcs=0;const ctx=new Proxy({},{get:(_,key)=>()=>{if(key==="arc")arcs++;},set:()=>true});
 h.c.document.createElement=()=>({style:{},getContext:()=>ctx,toDataURL:()=>"data:image/png;base64,cG5n"});
 const text=row.invitation.slice(0,2777),invitation=h.m.state().invitation={id,invitation:text,invitation_qr:row.qr};
 h.m.paint();assert.match(h.element.innerHTML,/class="sharing-qr-image packed" style="width:min\(100%,303px\)"/);assert.equal(arcs,1);assert.match(h.element.innerHTML,/Show the larger code/);
 h.m.qrOlder(true);assert.match(h.element.innerHTML,/class="sharing-qr-image" style="width:min\(100%,724px\)"/);assert.equal(arcs,2);assert.match(h.element.innerHTML,/Show the small code/);
 h.m.qrOlder(false);assert.match(h.element.innerHTML,/sharing-qr-image packed/);
 h.m.clearInvitation();assert.deepEqual([invitation.invitation,invitation.invitation_qr,invitation.qrImage],["","",""]);
 // No packed text, or one this page cannot read back: the invitation text is drawn as before.
 for(const qr of [undefined,"CINEMA2:AAAA"]){h.m.state().invitation={id,invitation:text,invitation_qr:qr};h.m.paint();assert.match(h.element.innerHTML,/width:min\(100%,724px\)/);assert.doesNotMatch(h.element.innerHTML,/larger code/);}
});
test("a large invitation shows its dense QR code at four whole pixels a module",()=>{
 const h=harness();
 h.c.document.createElement=()=>({style:{},getContext:()=>new Proxy({},{get:()=>()=>{},set:()=>true}),toDataURL:()=>"data:image/png;base64,cG5n"});
 for(const [length,width] of [[600,null],[2777,181*4],[2953,185*4]]){
  const prefix="cinema-connect-v1:",text=prefix+"a".repeat(length-prefix.length);h.m.state().invitation={id,invitation:text};
  h.m.paint();const shown=/<img class="sharing-qr-image"(?: style="width:min\(100%,(\d+)px\)")? src=/.exec(h.element.innerHTML);
  assert.ok(shown);assert.equal(shown[1]??null,width&&String(width));if(width)assert.equal(width,(h.m.qrMatrix(text).size+8)*4);
 }
});
test("an invitation too large for a QR code offers only its text",()=>{
 const h=harness();h.m.state().invitation={id,invitation:"cinema-connect-v1:"+"a".repeat(3000)};
 h.m.paint();assert.match(h.element.innerHTML,/too large for one QR code/);assert.match(h.element.innerHTML,/<details id="sharing-invitation-details" open>/);
 assert.doesNotMatch(h.element.innerHTML,/Send this QR code|This QR code contains/);
});
test("sharing QR result defaults to the image with collapsed text and PNG export",async()=>{
 const h=harness();const invitation={id,invitation:"cinema-share-v1:secret",qrImage:"data:image/png;base64,cG5n"};h.m.state().invitation=invitation;
 h.m.paint();assert.match(h.element.innerHTML,/sharing-qr-image/);assert.match(h.element.innerHTML,/<details id="sharing-invitation-details">/);assert.match(h.element.innerHTML,/Save QR code/);
 let clicked=0,removed=0,link;h.c.document.createElement=()=>link={click(){clicked++;},remove(){removed++;}};h.c.document.body={appendChild(){}};
 await h.m.qrExport(false);assert.equal(link.href,invitation.qrImage);assert.equal(link.download,"cinema-sharing-invitation.png");assert.equal(clicked,1);assert.equal(removed,1);assert.equal(h.requests.length,0);
 h.c.File=File;h.c.atob=atob;let shared;h.c.navigator={canShare:()=>true,share:async data=>{shared=data;}};
 await h.m.qrExport(true);assert.equal(shared.files[0].type,"image/png");assert.equal(await shared.files[0].text(),"png");
 h.c.navigator.canShare=()=>false;await h.m.qrExport(true);assert.match(h.element.innerHTML,/Use Save QR code/);
});
test("QR scan only fills a current draft and rejects stale editor account and explicit edits",async()=>{
 const h=harness();await h.m.open("import");const job=h.m.qrBegin();h.m.qrFinish(job,"cinema-share-v1:scanned");
 assert.equal(h.m.state().editor.text,"cinema-share-v1:scanned");assert.match(h.element.innerHTML,/Choose Import invitation/);assert.equal(h.requests.length,0);
 const invalid=h.m.qrBegin();h.m.qrFinish(invalid,"https://other.example");assert.match(h.m.state().editor.error,/not a Cinema/);assert.equal(h.m.state().editor.text,"cinema-share-v1:scanned");
 const edited=h.m.qrBegin();h.m.edit("text","cinema-share-v1:manual");h.m.qrFinish(edited,"cinema-share-v1:old");assert.equal(h.m.state().editor.text,"cinema-share-v1:manual");
 const closed=h.m.qrBegin();h.m.back();await h.m.open("import");h.m.qrFinish(closed,"cinema-share-v1:old");assert.equal(h.m.state().editor.text,"");
 const retired=h.m.qrBegin();h.m.retire();h.m.qrFinish(retired,"cinema-share-v1:old");assert.equal(h.m.state(),null);
});
test("QR upload bounds images and closes a late bitmap without restoring a retired draft",async()=>{
 const h=harness();await h.m.open("import");const input={files:[{type:"image/png",size:10485761}],value:"selected"};await h.m.qrUpload(input);assert.equal(input.value,"");assert.match(h.m.state().editor.error,/10 MiB/);assert.equal(h.requests.length,0);
 let release,closed=0;h.c.createImageBitmap=()=>new Promise(resolve=>release=resolve);input.files=[{type:"image/png",size:100}];
 const pending=h.m.qrUpload(input);h.m.back();await h.m.open("import");release({width:20,height:20,close(){closed++;}});await pending;
 assert.equal(closed,1);assert.equal(h.m.state().editor.text,"");assert.equal(h.requests.length,0);
});
test("QR camera permission arriving after page retirement stops every camera track",async()=>{
 const h=harness();await h.m.open("import");let release,stopped=0;h.c.navigator={mediaDevices:{getUserMedia:()=>new Promise(resolve=>release=resolve)}};
 const pending=h.m.qrScan();h.m.retire();release({getTracks:()=>[{stop(){stopped++;}},{stop(){stopped++;}}]});await pending;
 assert.equal(stopped,2);assert.equal(h.m.state(),null);assert.equal(h.requests.length,0);
});

test("automatic host setup reports required action without claiming peer reachability",()=>{
 const h=harness();
 const status={listener:"listening",certificate:{spki_sha256:endpoint.spki_sha256},address_manifest:null,host_setup:{state:"sign_in_required",message:"Open Tailscale on this host and sign in."}};
 const html=h.m.panel({...h.data,sharingStatus:status});
 assert.match(html,/Not connected\. Tailscale is signed out on this computer\./);assert.match(html,/Open the Tailscale app on/);assert.match(html,/Cinema finishes its setup by itself/);
 assert.match(html,/Missing — Cinema is preparing this host’s addresses/);assert.match(html,/Edit this Cinema’s addresses/);assert.doesNotMatch(html,/Sharing is ready|Connected to Tailscale/);
 const ready=h.m.panel({...h.data,sharingStatus:{...status,address_manifest:{revision:1n,endpoints:[endpoint]},host_setup:{state:"ready",tailscale_online:true,checked_at_ms:Date.now()}}});
 assert.match(ready,/Connected to Tailscale\. Sharing is ready\./);assert.match(ready,/Configured — reachability has not been verified/);assert.doesNotMatch(ready,/Not connected/);
});

test("setup polling continues after readiness and observes a later disconnect without replaying writes",async()=>{
 let disconnected=false;
 const h=harness(async(path)=>reply(path.endsWith("endpoints")?{manifest:{revision:1n,endpoints:[endpoint]}}:path.endsWith("network-authorization")?{configured:true,node_id:"node-a"}:{listener:"listening",node_id:"node-a",host_setup:{state:"ready",tailscale_online:!disconnected,message:"Private host setup is configured.",checked_at_ms:Date.now()}}));
 const timers=ownedTimers(h.c);
 assert.match(h.m.panel({...h.data,sharingStatus:{node_id:"node-a",listener:"listening",host_setup:{state:"pending",message:"Setting up…",checked_at_ms:Date.now()}}}),/Checking Tailscale…/);
 await timers.run(h.m.state().setupTimer);assert.equal(h.m.state().status.host_setup.state,"ready");assert.match(h.element.innerHTML,/Connected to Tailscale\. Sharing is ready\./);
 disconnected=true;await timers.run(h.m.state().setupTimer);assert.equal(h.m.state().status.host_setup.state,"ready");assert.match(h.element.innerHTML,/Not connected\. Tailscale is disconnected\./);assert.doesNotMatch(h.element.innerHTML,/Sharing is ready/);assert.equal(h.m.state().status.network_authorization.configured,true);assert.ok(h.requests.every(r=>r.options.method==="GET"));
 h.m.retire();assert.equal(timers.pending.size,0);assert.equal(h.m.state(),null);
});

test("unavailable peer explains setup and stale invitations without replaying the import",async()=>{
 const h=harness(async()=>reply({code:"sharing_peer_unavailable",error:"sharing peer unavailable"},502));
 await assert.rejects(h.m.request("/sharing/imports",{method:"POST",body:{invitation:"test"}}),error=>error.code==="sharing_peer_unavailable"&&/Check both Cinemas/.test(error.message)&&/fresh invitation/.test(error.message));
 assert.equal(h.requests.length,1);assert.equal(h.requests[0].options.method,"POST");
});


test("optional import name is trimmed locally, persisted in the request, and omitted for the Source default",async()=>{
 const h=harness(async()=>reply(imported()));
 await h.m.open("import");h.m.edit("text","cinema-share-v1:input");h.m.edit("name","  Alex’s Cinema  ");await h.m.save();
 assert.equal(h.m.parse(h.requests[0].options.body).name,"Alex’s Cinema");
 await h.m.open("import");h.m.edit("text","cinema-share-v1:input");h.m.edit("name","   ");await h.m.save();assert.equal(Object.hasOwn(h.m.parse(h.requests[1].options.body),"name"),false);
 await h.m.open("import");h.m.edit("text","cinema-share-v1:input");h.m.edit("name","😀".repeat(33));await h.m.save();assert.equal(h.requests.length,2);assert.match(h.m.state().editor.error,/128 bytes/);
 assert.throws(()=>h.m.friendlyName("Name\u0085control"));
 const timers=[];let probes=0;
 const combined=harness(async path=>path.endsWith("/sharing/connection")?reply({network:[],connected:++probes>1}):reply(imported()));
 combined.c.setTimeout=fn=>{timers.push(fn);return timers.length;};combined.c.clearTimeout=()=>{};
 await combined.m.open("import");combined.m.edit("text","cinema-connect-v1:AAAA");combined.m.edit("name","  Family films  ");await combined.m.save();
 assert.equal(combined.m.state().editor.waitingConnection,true);
 assert.match(combined.element.innerHTML,/Share name \(optional\)/);
 await timers.shift()();
 const writes=combined.requests.filter(r=>r.path.endsWith("/sharing/imports"));
 assert.equal(writes.length,1);assert.equal(combined.m.parse(writes[0].options.body).name,"Family films");
});
function renameDialog(h){
 const nodes=Object.fromEntries(["form","input",'button[type="button"]','button[type="submit"]','[role="alert"]'].map(key=>[key,{value:"",disabled:false,textContent:"",handlers:{},addEventListener(type,fn){this.handlers[type]=fn;},focus(){},select(){}}]));
 const dialog={innerHTML:"",handlers:{},setAttribute(){},querySelector(key){return nodes[key];},addEventListener(type,fn){this.handlers[type]=fn;},showModal(){this.open=true;},close(){this.open=false;},remove(){this.removed=true;}};
 h.c.document.createElement=tag=>{assert.equal(tag,"dialog");return dialog;};h.c.document.body={appendChild(){}};
 return {dialog,nodes,submit:()=>nodes.form.handlers.submit({preventDefault(){}}),cancel:()=>nodes['button[type="button"]'].handlers.click()};
}
test("rename dialog saves the recipient label with CAS without altering import identity or generations",async()=>{
 const h=harness(),ui=renameDialog(h),pending=h.m.rename(id,"Source");
 assert.match(ui.dialog.innerHTML,/for="sharing-rename-name"/);assert.match(ui.dialog.innerHTML,/local to your Cinema/);
 ui.nodes.input.value="  Family films  ";await ui.submit();assert.equal(await pending,"Family films");
 assert.equal(h.requests[0].path,"/api/v1/sharing/imports/"+id+"/name");assert.equal(h.requests[0].options.method,"PUT");assert.equal(h.requests[0].options.body,'{"expected_name":"Source","name":"Family films"}');assert.equal(ui.dialog.removed,true);
});
test("rename conflicts remain visible with no retry and cancelling sends no write",async()=>{
 const h=harness(async()=>reply({message:"Conflict"},409)),ui=renameDialog(h),pending=h.m.rename(id,"Source");ui.nodes.input.value="Family films";await ui.submit();
 assert.match(ui.nodes['[role="alert"]'].textContent,/renamed elsewhere/);assert.equal(ui.nodes['button[type="submit"]'].disabled,true);assert.equal(h.requests.length,1);ui.cancel();assert.equal(await pending,null);
 const cancelled=harness(),other=renameDialog(cancelled),waiting=cancelled.m.rename(id,"Source");other.cancel();assert.equal(await waiting,null);assert.equal(cancelled.requests.length,0);
});
test("leaving the page closes a pending rename and a late write cannot publish into the new page",async()=>{
 let release;const gate=new Promise(resolve=>release=resolve),h=harness(async()=>{await gate;return reply({updated:true});}),ui=renameDialog(h),pending=h.m.rename(id,"Source");
 ui.nodes.input.value="Family films";const writing=ui.submit();h.c.location.hash="#/";h.m.route();assert.equal(await pending,null);release();await writing;assert.equal(ui.dialog.removed,true);
});

test("combined invitation waits for private consent then imports once automatically",async()=>{
 const timers=[];let probes=0;
 const {c,m,requests}=harness(async(path)=>path.endsWith("/sharing/connection")?reply({network:[{ts_fqdn:"source.tail123.ts.net",invite_url:"https://login.tailscale.com/admin/invite/consent_123"}],connected:++probes>1}):reply(imported()));
 c.setTimeout=fn=>{timers.push(fn);return timers.length;};c.clearTimeout=()=>{};
 await m.open("import");m.edit("text","cinema-connect-v1:AAAA");await m.save();
 assert.equal(requests.filter(r=>r.path.endsWith("/sharing/imports")).length,0);
 assert.match(String(c.document.getElementById().innerHTML),/Authorize connection to source/);
 assert.equal(m.state().editor.waitingConnection,true);
 await timers.shift()();
 assert.equal(requests.filter(r=>r.path.endsWith("/sharing/imports")).length,1);
 assert.equal(m.state().editor.text,"");
});
const consent=(outcome,connected=false)=>reply({network:[{ts_fqdn:"source.tail123.ts.net",invite_url:"https://login.tailscale.com/admin/invite/consent_123"}],connected,acceptance:outcome?[{ts_fqdn:"source.tail123.ts.net",outcome}]:null});
test("an import Cinema authorizes itself shows no link, and only the explicit import asks for it",async()=>{
 const timers=[];let probes=0;
 const {c,m,requests,element}=harness(async(path)=>path.endsWith("/sharing/connection")?(++probes===1?consent("accepted"):consent(null,true)):reply(imported()));
 c.setTimeout=fn=>{timers.push(fn);return timers.length;};c.clearTimeout=()=>{};
 await m.open("import");m.edit("text","cinema-connect-v1:AAAA");await m.save();
 assert.doesNotMatch(element.innerHTML,/admin\/invite/);assert.match(element.innerHTML,/Cinema authorized the Tailscale connection to source/);
 await timers.shift()();
 const checks=requests.filter(r=>r.path.endsWith("/sharing/connection")).map(r=>JSON.parse(r.options.body).accept);
 assert.deepEqual(checks,[true,undefined]);assert.equal(requests.filter(r=>r.path.endsWith("/sharing/imports")).length,1);
});
test("a share Cinema could not authorize names the reason and keeps the link",async()=>{
 for(const [outcome,text] of [["no_key",/No Tailscale API key is saved/],["different_account",/different Tailscale account/],["refused",/expired, been used already/],["something_new",/couldn.{1,6}t authorize this connection/]]){
  const {c,m,element}=harness(async()=>consent(outcome));c.setTimeout=()=>1;c.clearTimeout=()=>{};
  await m.open("import");m.edit("text","cinema-connect-v1:AAAA");await m.save();
  assert.match(element.innerHTML,text);assert.match(element.innerHTML,/Authorize connection to source/);
 }
});
test("an authorized share that never connects says what to check instead of offering its used link",async()=>{
 const timers=[];let probes=0;const {c,m,element}=harness(async()=>++probes===1?consent("already_shared"):consent(null));
 c.setTimeout=fn=>{timers.push(fn);return timers.length;};c.clearTimeout=()=>{};
 await m.open("import");m.edit("text","cinema-connect-v1:AAAA");await m.save();assert.doesNotMatch(element.innerHTML,/admin\/invite/);
 for(let i=0;i<10;i++)await timers.shift()();
 assert.match(element.innerHTML,/already accepted/);assert.doesNotMatch(element.innerHTML,/admin\/invite/);
});
test("a link that added another device is reported and not offered again",async()=>{
 const {c,m,element}=harness(async()=>consent("unexpected_device"));c.setTimeout=()=>1;c.clearTimeout=()=>{};
 await m.open("import");m.edit("text","cinema-connect-v1:AAAA");await m.save();
 assert.match(element.innerHTML,/added a different device/);assert.doesNotMatch(element.innerHTML,/admin\/invite/);
});
test("combined invitation never resumes after authorization changes",async()=>{
 const timers=[];
 const {c,m,requests}=harness(async()=>reply({network:[{ts_fqdn:"source.tail123.ts.net",invite_url:"https://login.tailscale.com/admin/invite/consent_123"}],connected:false}));
 c.setTimeout=fn=>{timers.push(fn);return timers.length;};c.clearTimeout=()=>{};
 await m.open("import");m.edit("text","cinema-connect-v1:AAAA");await m.save();m.retire();
 for(const fn of timers)await fn();
 assert.equal(requests.filter(r=>r.path.endsWith("/sharing/imports")).length,0);
});
test("combined invitation rejects arbitrary consent destinations before publishing links",async()=>{
 const {m,requests,element}=harness(async()=>reply({network:[{ts_fqdn:"source.tail123.ts.net",invite_url:"https://evil.invalid/admin/invite/token"}],connected:false}));
 await m.open("import");m.edit("text","cinema-connect-v1:AAAA");await m.save();
 assert.match(m.state().editor.error,/Invalid private connection/);assert.doesNotMatch(element.innerHTML,/href="https:\/\/evil/);
 assert.equal(requests.length,1);
});
test("connected combined invitation imports directly without a second consent action",async()=>{
 const {m,requests}=harness(async(path)=>path.endsWith("/sharing/connection")?reply({network:[{ts_fqdn:"source.tail123.ts.net",invite_url:"https://login.tailscale.com/admin/invite/consent_123"}],connected:true}):reply(imported()));
 await m.open("import");m.edit("text","cinema-connect-v1:AAAA");await m.save();
 assert.deepEqual(requests.map(r=>r.path),["/api/v1/sharing/connection","/api/v1/sharing/imports"]);
 assert.equal(JSON.parse(requests[0].options.body).probe,true);
});
test("revoked recipients are never listed while current actions keep their original row identity",async()=>{
 const h=harness(),old=exported(),current=exported();old.recipient_name="Old recipient";old.grant.state="revoked";current.recipient_name="Current recipient";current.grant.id="66666666-6666-4666-8666-666666666666";
 h.m.state().exports=[old,current];h.m.paint();
 assert.doesNotMatch(h.element.innerHTML,/Old recipient/);assert.match(h.element.innerHTML,/Current recipient wants to connect/);assert.match(h.element.innerHTML,/sharingApprove\(1\)/);assert.doesNotMatch(h.element.innerHTML,/Show revoked connections|Load more connections|sharingOpen\('revoke'/);
 await h.m.open("approve",1);assert.equal(h.m.state().editor.row.grant.id,current.grant.id);
});
test("failed combined connection is actionable, bounded, retryable, and never saves an unverified import",async()=>{
 const timers=[],h=harness(async()=>reply({name:"Owner Cinema",network:[],connected:false,connection_error:"sharing_identity_mismatch"}));
 h.c.setTimeout=fn=>{timers.push(fn);return timers.length;};h.c.clearTimeout=()=>{};
 await h.m.open("import");h.m.edit("text","cinema-connect-v1:AAAA");await h.m.save();
 assert.match(h.element.innerHTML,/different Cinema identity/);assert.match(h.element.innerHTML,/has not been imported yet/);assert.match(h.element.innerHTML,/Leaving this form cancels/);
 for(let i=0;i<10;i++)await timers.shift()();
 assert.equal(h.m.state().editor.waitingConnection,false);assert.match(h.element.innerHTML,/Automatic checks paused/);assert.match(h.element.innerHTML,/Try connection again/);assert.equal(timers.length,0);
 assert.ok(h.requests.every(r=>r.path.endsWith("/sharing/connection")));assert.ok(h.requests.every(r=>JSON.parse(r.options.body).probe===true));
 await h.m.save();assert.equal(h.m.state().editor.waitingConnection,true);assert.equal(timers.length,1);
});
test("editing a waiting invitation cancels its old timer and schedules checks for the new draft",async()=>{
 const timers=[],cleared=[],h=harness(async()=>reply({network:[],connected:false,connection_error:"sharing_peer_unavailable"}));
 h.c.setTimeout=fn=>{timers.push(fn);return timers.length;};h.c.clearTimeout=id=>cleared.push(id);
 await h.m.open("import");h.m.edit("text","cinema-connect-v1:AAAA");await h.m.save();
 h.m.edit("text","cinema-connect-v1:BBBB");assert.deepEqual(cleared,[1]);await h.m.save();assert.equal(timers.length,2);
 const before=h.requests.length;await timers[0]();assert.equal(h.requests.length,before);
 await timers[1]();assert.equal(h.requests.length,before+1);assert.equal(JSON.parse(h.requests.at(-1).options.body).invitation,"cinema-connect-v1:BBBB");
});
test("QR replacement of a waiting invitation clears consent and timer state before the new import",async()=>{
 const timers=[],cleared=[],h=harness(async()=>reply({network:[],connected:false,connection_error:"sharing_peer_unavailable"}));
 h.c.setTimeout=fn=>{timers.push(fn);return timers.length;};h.c.clearTimeout=id=>cleared.push(id);
 await h.m.open("import");h.m.edit("text","cinema-connect-v1:AAAA");await h.m.save();
 h.m.qrFinish(h.m.qrBegin(),"cinema-connect-v1:BBBB");
 assert.deepEqual(cleared,[1]);assert.equal(h.m.state().editor.waitingConnection,false);assert.equal(h.m.state().editor.connection,null);assert.equal(h.m.state().editor.connectionVerified,false);
 await h.m.save();assert.equal(timers.length,2);assert.equal(JSON.parse(h.requests.at(-1).options.body).invitation,"cinema-connect-v1:BBBB");
});
test("connection list observes a new pairing request automatically and stops after account retirement",async()=>{
 const fresh=exported();fresh.recipient_name="New pairing request";
 const h=harness(async path=>reply(path.endsWith("/imports")?{imports:[imported()]}:path.endsWith("/invitations")?{invitations:[]}:{exports:[fresh],next:null})),timers=[];
 h.m.state().exports=[];h.c.setTimeout=fn=>{timers.push(fn);return timers.length;};h.c.clearTimeout=()=>{};h.m.paint();
 await timers.shift()();assert.match(h.element.innerHTML,/New pairing request wants to connect/);assert.match(h.element.innerHTML,/Needs your approval/);assert.ok(h.requests.every(r=>r.options.method==="GET"));
 const before=h.requests.length;h.m.retire();for(const fn of timers)await fn();assert.equal(h.requests.length,before);
});
test("export history pages cannot hide a new pending recipient from initial reads or automatic refresh",async()=>{
 const revoked=Array.from({length:32},(_,i)=>{const row=exported();row.grant.id=(i+1).toString(16).padStart(8,"0")+"-1111-4111-8111-111111111111";row.grant.state="revoked";row.recipient_name="Old recipient "+i;return row;}),cursor=revoked.at(-1).grant.id;
 const pending=exported();pending.recipient_name="Newest request";
 const h=harness(async path=>reply(path.endsWith("/imports")?{imports:[]}:path.endsWith("/invitations")?{invitations:[]}:path.includes("?after=")?{exports:[pending],next:null}:{exports:revoked,next:cursor}));
 const list=await h.m.read("/sharing/exports");assert.equal(list.exports.length,33);assert.equal(list.next,null);assert.ok(h.requests.some(r=>r.path==="/api/v1/sharing/exports?after="+cursor));
 h.m.state().exports=list.exports;h.m.paint();assert.match(h.element.innerHTML,/Newest request wants to connect/);assert.doesNotMatch(h.element.innerHTML,/Old recipient/);
 h.m.state().exports=[];const timers=[];h.c.setTimeout=fn=>{timers.push(fn);return timers.length;};h.c.clearTimeout=()=>{};h.m.paint();await timers.shift()();
 assert.match(h.element.innerHTML,/Newest request wants to connect/);assert.doesNotMatch(h.element.innerHTML,/Old recipient|Show revoked/);
});
test("network authorization refreshes saved status after clearing the transient API key",async()=>{
 let configured=false;
 const h=harness(async(path,options)=>{if(options.method==="PUT")configured=true;return listReply(path)||reply(path.endsWith("/status")?readyStatus():path.endsWith("/endpoints")?{manifest:{revision:1n,endpoints:[endpoint]}}:{configured,node_id:"node-a"});}),{c,m,requests,element}=h;ownedTimers(c);
 await m.open("network");assert.equal(m.state().editor.networkStatus.configured,false);m.edit("text","tskey-api-fixture");const editor=m.state().editor;await m.save();
 assert.equal(editor.text,"");assert.equal(editor.saved,true);assert.equal(editor.networkStatus.configured,true);assert.equal(m.state().status.network_authorization.configured,true);assert.equal(requests.length>=3,true);
 assert.equal(requests[0].options.body,null);assert.equal(requests[2].options.method,"GET");
 assert.equal(requests[1].path,"/api/v1/sharing/network-authorization");
 assert.deepEqual(JSON.parse(requests[1].options.body),{token:"tskey-api-fixture"});
 assert.equal(m.state().editor,null);assert.equal(m.state().flash,"Tailscale account saved.");await settle(h);
 assert.match(element.innerHTML,/Tailscale account saved\./);assert.match(element.innerHTML,/Ready · your Tailscale account is linked/);assert.match(element.innerHTML,/Update key/);assert.doesNotMatch(element.innerHTML,/tskey-api-fixture|Not set up/);
 assert.equal(requests.filter(r=>r.options.method==="PUT").length,1);assert.equal(requests.filter(r=>r.path==="/api/v1/sharing/status").length,1);
});

test("automatic endpoint discovery refreshes an open invitation without losing library choices",async()=>{
 const timers=[];let reads=0;
 const {c,m,requests}=harness(async(path)=>{
  if(path.endsWith("/libraries"))return reply([{id:1n,name:"Movies",kind:"movies"}]);
  if(path.endsWith("/sharing/status"))return reply({host_setup:{state:"ready",message:"Private connection ready"}});
  if(path.endsWith("/sharing/endpoints"))return reply({manifest:++reads===1?null:{revision:1n,endpoints:[endpoint]}});
  throw new Error("No mutation should be sent");
 });
 c.setTimeout=fn=>{timers.push(fn);return timers.length;};c.clearTimeout=()=>{};
 m.state().status.host_setup={state:"pending",message:"Discovering private connection"};
 await m.open("invite");m.select(0,true);
 assert.equal(m.state().editor.needsEndpoints,true);
 assert.deepEqual([...m.state().editor.selected],["1"]);
 await timers.shift()();
 assert.equal(m.state().editor.needsEndpoints,false);
 assert.deepEqual([...m.state().editor.selected],["1"]);
 assert.equal(requests.filter(r=>r.options.method!=="GET").length,0);
});


test("Tailscale setup and account action are visible before advanced details and distinguish cluster scope",()=>{
 const h=harness();h.c.SERVER={cluster_enabled:true};
 const html=h.m.panel({...h.data,sharingStatus:{listener:"listening",host_setup:{state:"ready",tailscale_online:true,checked_at_ms:Date.now()},network_authorization:{configured:false}}});
 const front=firstCards(html);
 assert.match(front,/Connected to Tailscale\. Sharing is ready\./);assert.match(front,/<strong>Tailscale:<\/strong> Running and signed in on this computer/);assert.doesNotMatch(front,/Private forwarding:|Cinema listener:/);assert.match(front,/Not set up\. Only needed when the other person has their own Tailscale account\./);
 assert.match(front,/<h3>This cluster<\/h3>/);assert.match(front,/<h3>Servers in this cluster<\/h3>/);assert.match(front,/Checking the servers in this cluster/);
 assert.doesNotMatch(front,/public-key pin|Playback recovery/);assert.match(front,/<button type="button" class="linkbtn" onclick="sharingOpen\('network'\)">Link account<\/button>/);assert.doesNotMatch(html,/Connection setup needs attention/);
 assert.match(html.split('<details class="setdetails"')[0],/Tailscale connection/);
});

test("a saved API key never substitutes for host connectivity or a live provider check",()=>{
 const h=harness();const html=h.m.panel({...h.data,sharingStatus:{listener:"not_started",host_setup:{state:"sign_in_required",checked_at_ms:Date.now()},network_authorization:{configured:true}}});
 assert.match(html,/Not connected\. Tailscale is signed out on this computer\./);assert.doesNotMatch(html,/Connected to Tailscale|Sharing is ready|Ready · your Tailscale account is linked/);
 const stale=h.m.panel({...h.data,sharingStatus:{listener:"listening",host_setup:{state:"ready",tailscale_online:true,checked_at_ms:Date.now()-60000},network_authorization:{configured:true}}});
 assert.match(stale,/Can't tell right now\. The last check didn't finish\./);assert.doesNotMatch(stale,/Connected to Tailscale/);
 const future=h.m.panel({...h.data,sharingStatus:{host_setup:{state:"ready",tailscale_online:true,checked_at_ms:Date.now()+60000},network_authorization:{configured:true}}});assert.match(future,/Can't tell right now/);assert.doesNotMatch(future,/Connected to Tailscale/);
});

test("failed saved-status read after a confirmed key save preserves confirmation without repeating the write",async()=>{
 let reads=0;
 const h=harness(async(path,options)=>options.method==="PUT"?reply({configured:true}):listReply(path)||(++reads===1?reply({configured:false,node_id:"node-a"}):reply({message:"status unavailable"},503)));
 ownedTimers(h.c);await h.m.open("network");h.m.edit("text","tskey-api-fixture");const editor=h.m.state().editor;await h.m.save();await settle(h);
 assert.equal(editor.saved,true);assert.equal(editor.text,"");assert.equal(editor.networkStatus,null);
 assert.match(editor.error,/API key was saved, but its saved status could not be refreshed/);assert.equal(h.m.state().editor,editor,"the uncertain readback stays visible");assert.match(h.element.innerHTML,/API key was saved, but its saved status could not be refreshed/);assert.doesNotMatch(h.element.innerHTML,/tskey-api-fixture/);
 assert.equal(h.requests.filter(r=>r.options.method==="PUT").length,1);await h.m.save();assert.equal(h.requests.filter(r=>r.options.method==="PUT").length,1);
});

test("failed connection status refresh clears the connected claim and never publishes after retirement",async()=>{
 const h=harness(async()=>reply({message:"status unavailable"},503)),timers=ownedTimers(h.c);
 h.m.panel({...h.data,sharingStatus:{node_id:"node-a",listener:"listening",host_setup:{state:"ready",tailscale_online:true,checked_at_ms:Date.now()},network_authorization:{configured:true}}});h.m.paint();
 assert.match(h.element.innerHTML,/Connected to Tailscale\. Sharing is ready\./);await timers.run(h.m.state().setupTimer);assert.match(h.element.innerHTML,/Can't tell right now\. The last check didn't finish\./);assert.doesNotMatch(h.element.innerHTML,/Connected to Tailscale/);
 const count=h.requests.length;h.m.retire();assert.equal(timers.pending.size,0);assert.equal(h.requests.length,count);
});


test("a confirmed key save with missing readback reports this node's missing authorization",async()=>{
 const h=harness(async(path,options)=>listReply(path)||reply(path.endsWith("/status")?readyStatus():path.endsWith("/endpoints")?{manifest:{revision:1n,endpoints:[endpoint]}}:{configured:options.method==="PUT",node_id:"node-a"}));
 ownedTimers(h.c);await h.m.open("network");h.m.edit("text","tskey-api-fixture");const editor=h.m.state().editor;await h.m.save();await settle(h);
 assert.equal(editor.saved,true);assert.equal(editor.text,"");assert.equal(h.m.state().status.network_authorization.configured,false);
 assert.match(editor.error,/no API key is available on this node/);assert.match(h.element.innerHTML,/no API key is available on this node/);assert.doesNotMatch(h.element.innerHTML,/Ready · your Tailscale account is linked/);assert.equal(h.requests.filter(r=>r.options.method==="PUT").length,1);
});

test("a deferred status observation started before Save cannot overwrite confirmed authorization",async()=>{
 let releaseOld,reads=0,configured=false;
 const old=new Promise(resolve=>releaseOld=resolve);
 const h=harness(async(path,options)=>{
  if(listReply(path))return listReply(path);
  if(path.endsWith("/status"))return reply(readyStatus());
  if(path.endsWith("/endpoints"))return reply({manifest:{revision:1n,endpoints:[endpoint]}});
  if(options.method==="PUT"){configured=true;return reply({configured:true});}
  if(path.endsWith("/network-authorization")){if(++reads===2)return old;return reply({configured,node_id:"node-a"});}
  throw new Error("unexpected request");
 }),timers=ownedTimers(h.c);
 h.m.panel({...h.data,sharingStatus:readyStatus()});await h.m.open("network");
 const observed=timers.run(h.m.state().setupTimer);await new Promise(setImmediate);
 const oldRequest=h.requests.filter(r=>r.path.endsWith("/network-authorization")).at(-1);assert.equal(h.m.state().setupInFlight,true);
 h.m.edit("text","tskey-api-fixture");const editor=h.m.state().editor;await h.m.save();assert.equal(oldRequest.options.signal.aborted,true);
 assert.equal(editor.networkStatus.configured,true);assert.equal(h.m.state().status.network_authorization.configured,true);
 releaseOld(reply({configured:false,node_id:"node-a"}));await observed;await settle(h);
 assert.equal(editor.networkStatus.configured,true);assert.equal(h.m.state().status.network_authorization.configured,true);assert.match(h.element.innerHTML,/Ready · your Tailscale account is linked/);
 assert.equal(h.requests.filter(r=>r.options.method==="PUT").length,1);h.m.retire();assert.equal(timers.pending.size,0);
});

test("account observations and Save readback refuse another node's authorization",async()=>{
 const mismatch=harness(async path=>reply(path.endsWith("/status")?readyStatus():path.endsWith("/endpoints")?{manifest:{revision:1n,endpoints:[endpoint]}}:{configured:true,node_id:"node-b"}));
 const status=await mismatch.m.read("/sharing/status");assert.equal(status.network_authorization,null);assert.match(status.network_authorization_error,/different or unidentified node/);
 const html=mismatch.m.panel({...mismatch.data,sharingStatus:status});assert.match(html,/Could not be checked right now/);assert.match(html,/different or unidentified node/);assert.doesNotMatch(html,/Ready · your Tailscale account is linked/);
 ownedTimers(mismatch.c);await mismatch.m.open("network");assert.equal(mismatch.m.state().editor.ready,false);mismatch.m.edit("text","tskey-api-fixture");await mismatch.m.save();assert.equal(mismatch.requests.some(r=>r.options.method==="PUT"),false);
 let reads=0;
 const changed=harness(async(path,options)=>{
  if(listReply(path))return listReply(path);
  if(path.endsWith("/status"))return reply(readyStatus());
  if(path.endsWith("/endpoints"))return reply({manifest:{revision:1n,endpoints:[endpoint]}});
  return reply(options.method==="PUT"?{configured:true}:{configured:++reads>1,node_id:reads===1?"node-a":"node-b"});
 });
 ownedTimers(changed.c);await changed.m.open("network");changed.m.edit("text","tskey-api-fixture");const editor=changed.m.state().editor;await changed.m.save();await settle(changed);
 assert.equal(editor.saved,true);assert.equal(editor.networkStatus,null);assert.equal(changed.m.state().status.network_authorization,null);
 assert.match(changed.element.innerHTML,/saved status could not be refreshed|different or unidentified node/);assert.doesNotMatch(changed.element.innerHTML,/Ready · your Tailscale account is linked/);assert.equal(changed.requests.filter(r=>r.options.method==="PUT").length,1);
});

test("a detected serving-node change prevents a key write before Save",async()=>{
 const h=harness(async()=>reply({configured:false,node_id:"node-a"}));ownedTimers(h.c);await h.m.open("network");h.m.edit("text","tskey-api-fixture");h.m.state().status.node_id="node-b";await h.m.save();
 assert.equal(h.requests.some(r=>r.options.method==="PUT"),false);assert.match(h.element.innerHTML,/serving node changed/);
});

test("a hung status or account refresh expires visibly, aborts once and cannot publish after retirement",async()=>{
 for(const hangingPath of ["/status","/network-authorization"]){
  let release,clock=Date.now();const hung=new Promise(resolve=>release=resolve);
  const h=harness(async(path)=>path.endsWith(hangingPath)?hung:path.endsWith("/endpoints")?reply({manifest:{revision:1n,endpoints:[endpoint]}}):path.endsWith("/status")?reply(readyStatus(clock)):reply({configured:false,node_id:"node-a"})),timers=ownedTimers(h.c);
  h.c.Date=class extends Date{static now(){return clock;}};
  h.m.panel({...h.data,sharingStatus:readyStatus(clock)});h.m.paint();
  const pending=timers.run(h.m.state().setupTimer);await new Promise(setImmediate);
  const request=h.requests.find(r=>r.path.endsWith(hangingPath));assert.ok(request);assert.equal(h.m.state().setupInFlight,true);
  h.m.paint();assert.equal(h.m.state().setupTimer,null);assert.equal(h.requests.filter(r=>r.path.endsWith("/status")).length,1);
  clock+=31000;await timers.run(h.m.state().freshnessTimer);assert.match(h.element.innerHTML,/Can't tell right now\. The last check didn't finish\./);
  await timers.run(h.m.state().setupDeadlineTimer);await pending;assert.equal(request.options.signal.aborted,true);assert.equal(h.m.state().setupInFlight,false);assert.equal(h.m.state().setupController,null);assert.equal(h.m.state().setupDeadlineTimer,null);assert.ok(h.m.state().setupTimer);
  const count=h.requests.length;h.m.retire();assert.equal(timers.pending.size,0);release(reply(readyStatus(clock)));await new Promise(setImmediate);assert.equal(h.m.state(),null);assert.equal(h.element.innerHTML,"");assert.equal(h.requests.length,count);
 }
});

test("retiring a hung observation aborts and settles its owner without waiting for a fetch reply",async()=>{
 let release;const hung=new Promise(resolve=>release=resolve);
 const h=harness(async()=>hung),timers=ownedTimers(h.c);h.m.panel({...h.data,sharingStatus:readyStatus()});
 const pending=timers.run(h.m.state().setupTimer);await new Promise(setImmediate);const request=h.requests[0];assert.equal(request.options.signal.aborted,false);
 h.m.retire();await pending;assert.equal(request.options.signal.aborted,true);assert.equal(timers.pending.size,0);release(reply(readyStatus()));await new Promise(setImmediate);assert.equal(h.element.innerHTML,"");
});

test("background connection observations preserve the key editor's input and selection",async()=>{
 const h=harness(async(path)=>reply(path.endsWith("/status")?readyStatus():path.endsWith("/endpoints")?{manifest:{revision:1n,endpoints:[endpoint]}}:{configured:false,node_id:"node-a"})),timers=ownedTimers(h.c);
 h.m.panel({...h.data,sharingStatus:readyStatus()});await h.m.open("network");h.m.edit("text","tskey-api-draft");
 const input={value:"tskey-api-draft",selectionStart:7,selectionEnd:9};h.c.document.activeElement=input;
 const editorHTML=h.element.innerHTML,editor=h.m.state().editor,before=h.m.state().status;
 await timers.run(h.m.state().setupTimer);
 assert.equal(h.element.innerHTML,editorHTML);assert.equal(h.c.document.activeElement,input);assert.equal(input.selectionStart,7);assert.equal(input.selectionEnd,9);assert.equal(h.m.state().editor,editor);assert.equal(editor.text,"tskey-api-draft");assert.notEqual(h.m.state().status,before);assert.equal(h.m.state().status.host_setup.state,"ready");h.m.retire();assert.equal(timers.pending.size,0);
});

test("a hung post-save authorization readback preserves confirmed Save, aborts and never repeats PUT",async()=>{
 for(const finish of ["timeout","retire"]){
  let release,reads=0,writes=0;const hung=new Promise(resolve=>release=resolve);
  const h=harness(async(path,options)=>{
   if(options.method==="PUT"){writes++;return reply({configured:true});}
   if(listReply(path))return listReply(path);
   if(path.endsWith("/status"))return reply(readyStatus());
   if(path.endsWith("/endpoints"))return reply({manifest:{revision:1n,endpoints:[endpoint]}});
   if(++reads===1)return reply({configured:false,node_id:"node-a"});
   if(reads===2)return hung;
   return reply({configured:true,node_id:"node-a"});
  }),timers=ownedTimers(h.c);
  await h.m.open("network");h.m.edit("text","tskey-api-fixture");const saving=h.m.save();await new Promise(setImmediate);
  const editor=h.m.state().editor,request=h.requests.at(-1);assert.equal(editor.saved,true);assert.equal(editor.text,"");assert.equal(h.m.state().busy,true);assert.match(h.element.innerHTML,/Saved\./);assert.doesNotMatch(h.element.innerHTML,/Saving…/);assert.equal(request.options.signal.aborted,false);
  if(finish==="timeout"){
   await timers.run(h.m.state().networkReadDeadlineTimer);await saving;await settle(h);
   assert.equal(h.m.state().busy,false);assert.equal(editor.busy,false);assert.equal(editor.saved,true);assert.equal(h.m.state().networkReadController,null);assert.equal(h.m.state().networkReadDeadlineTimer,null);
   assert.match(editor.error,/API key was saved, but its saved status could not be refreshed/);assert.equal(h.m.state().editor,editor,"the uncertain readback stays visible");
   await h.m.save();assert.equal(writes,1);
  }else{h.m.retire();await saving;assert.equal(h.m.state(),null);assert.equal(h.element.innerHTML,"");}
  assert.equal(request.options.signal.aborted,true);assert.equal(writes,1);release(reply({configured:false,node_id:"node-a"}));await new Promise(setImmediate);
  if(finish==="timeout"){assert.notEqual(h.m.state().status.network_authorization?.configured,false,"the late aborted reply cannot publish");h.m.retire();}
  else assert.equal(h.m.state(),null);
  assert.equal(timers.pending.size,0);
 }
});

test("a hung initial account read is bounded and cannot restore authorization after timeout",async()=>{
 let release;const hung=new Promise(resolve=>release=resolve),h=harness(async()=>hung),timers=ownedTimers(h.c);
 const opening=h.m.open("network");await new Promise(setImmediate);const request=h.requests[0];assert.equal(h.m.state().busy,true);
 await timers.run(h.m.state().networkReadDeadlineTimer);await opening;
 assert.equal(h.m.state().busy,false);assert.equal(h.m.state().editor.ready,false);assert.match(h.m.state().editor.error,/timed out/);assert.equal(request.options.signal.aborted,true);assert.equal(h.m.state().networkReadController,null);assert.equal(h.m.state().networkReadDeadlineTimer,null);
 h.m.retire();release(reply({configured:true,node_id:"node-a"}));await new Promise(setImmediate);assert.equal(h.m.state(),null);assert.equal(h.element.innerHTML,"");assert.equal(timers.pending.size,0);
});


test("configured forwarding alone never claims a live Tailscale connection",()=>{
 const h=harness();
 const down=readyStatus();down.host_setup.tailscale_online=false;
 const html=firstCards(h.m.panel({...h.data,sharingStatus:down}));
 assert.match(html,/Not connected\. Tailscale is disconnected\./);assert.doesNotMatch(html,/Sharing is ready|Connected to Tailscale/);assert.match(html,/Open Tailscale on <strong>this computer<\/strong> and choose Connect/);
 const attention=readyStatus();attention.host_setup.state="port_conflict";attention.host_setup.message="Resolve this host's private forwarding conflict.";
 const conflict=firstCards(h.m.panel({...h.data,sharingStatus:attention}));
 assert.match(conflict,/Almost ready\. Other Cinemas can't reach this server yet\./);assert.match(conflict,/port 32443 on this computer is already used by another Tailscale Serve rule/);assert.doesNotMatch(conflict,/Sharing is ready/);
});
test("ready host setup without a boolean or timed liveness observation never claims a Tailscale connection",()=>{
 const h=harness();
 for(const online of [undefined,"true"]){
  const status=readyStatus();status.host_setup.tailscale_online=online;
  assert.doesNotMatch(firstCards(h.m.panel({...h.data,sharingStatus:status})),/Connected to Tailscale\. Sharing is ready\./,String(online));
 }
 const untimed=readyStatus();untimed.host_setup.checked_at_ms=null;
 assert.doesNotMatch(firstCards(h.m.panel({...h.data,sharingStatus:untimed})),/Connected to Tailscale\. Sharing is ready\./,"untimed");
});

function diagnosis(over={}){return {connected:false,outcome:"not_shared",summary:"source.private.ts.net is not in this Cinema's Tailscale network, so this Cinema cannot reach it.",next_step:"Open the invitation's Tailscale link and accept it while signed in to the Tailscale account owner-b@example.com.",checked_at_ms:BigInt(Date.now()),elapsed_ms:5001n,attempts:[{ts_fqdn:"source.private.ts.net",address:"100.127.255.254:8443",result:"timed_out",elapsed_ms:5001n,visible:false}],...over};}
test("connection status names this host's Tailscale account and the failing setup step",()=>{
 const h=harness(),status=readyStatus();status.host_setup.tailscale={login_name:"owner-b@example.com",tailnet:"owner-b@example.com",dns_name:"cinema-b.tail222.ts.net",ipv4:"100.64.2.2"};
 const html=firstCards(h.m.panel({...h.data,sharingStatus:status}));
 assert.match(html,/Signed in as <strong>owner-b@example.com<\/strong>/);assert.match(html,/this server is <strong>cinema-b.tail222.ts.net<\/strong> \(100.64.2.2\)/);
 assert.match(html,/<strong>Reachable by other Cinemas:<\/strong> Private port 32443 forwards to Cinema/);
 const broken={...readyStatus(),host_setup:{state:"unavailable",message:"Private host setup could not be verified.",detail:"`tailscale status --json --peers=false` did not answer with status information. It printed: The Tailscale GUI failed to start",checked_at_ms:Date.now()}};
 const failing=firstCards(h.m.panel({...h.data,sharingStatus:broken}));
 assert.match(failing,/<h3>Not ready\.<\/h3>/);assert.match(failing,/Private host setup could not be verified\./);assert.match(failing,/The Tailscale GUI failed to start/);assert.match(failing,/class="sx-status bad"/);
});
test("an unreachable saved import is explained once automatically and on demand",async()=>{
 const h=harness(async(path)=>path.endsWith("/connection")?reply({import_id:id,node_id:"node-a",diagnosis:diagnosis()}):reply({}));
 const status={...readyStatus(),imports:[{import_id:id,lifecycle_generation:large,endpoint_generation:large,checked_at_ms:BigInt(Date.now()),connection:"unavailable"}]};
 h.m.panel({...h.data,sharingStatus:status});
 await new Promise(resolve=>setImmediate(resolve));await new Promise(resolve=>setImmediate(resolve));
 assert.deepEqual(h.requests.map(r=>r.path),["/api/v1/sharing/imports/"+id+"/connection"]);assert.equal(h.requests[0].options.method,"GET");
 assert.match(h.element.innerHTML,/<span class="pill bad">Not reachable<\/span>/);assert.match(h.element.innerHTML,/is not in this Cinema&#39;s Tailscale network|is not in this Cinema's Tailscale network/);assert.match(h.element.innerHTML,/sharingCheckImport\(0\)/);
 h.m.paint();await new Promise(resolve=>setImmediate(resolve));assert.equal(h.requests.length,1,"automatic explanation runs once per page");
 await vm.runInContext("sharingCheckImport(0)",h.c);assert.equal(h.requests.length,2);
 const healthy=harness(),html=healthy.m.panel({...healthy.data,sharingStatus:{...readyStatus(),imports:[{import_id:id,lifecycle_generation:large,endpoint_generation:large,checked_at_ms:BigInt(Date.now()),connection:"responding"}]}});
 await new Promise(resolve=>setImmediate(resolve));assert.equal(healthy.requests.length,0);assert.match(html,/<span class="pill ok">Reachable<\/span>/);assert.doesNotMatch(html,/sharingCheckImport\(/);
});
test("recipients and unused invitations show whether their Tailscale share was accepted",()=>{
 const h=harness(),status=readyStatus(),other="77777777-7777-4777-8777-777777777777",invite=(inviteId)=>({id:inviteId,library_ids:["7"],created_at_ms:BigInt(Date.now()),expires_at_ms:BigInt(Date.now()+2*86400000)});
 status.network_authorization={configured:true,node_id:"node-a",tailnet:"tail111.ts.net",shares:[{invitation_id:id,created_at_ms:1n,shares:[{device:"cinema-a.tail111.ts.net",accepted:true,accepted_by:"owner-b@example.com"}]},{invitation_id:other,created_at_ms:1n,shares:[{device:"cinema-a.tail111.ts.net",accepted:false}]}]};
 h.m.state().invitations=[invite(id),invite(other)];
 const html=h.m.panel({...h.data,sharingStatus:status});
 assert.match(html,/Ready · your Tailscale account is linked \(tail111.ts.net\)/);
 assert.match(html,/Sent · not used yet/);assert.match(html,/Tailscale share accepted/);assert.match(html,/Tailscale share not accepted yet/);
});
test("the import form names the account that must accept the share and shows why it is waiting",async()=>{
 const timers=[],h=harness(async()=>reply({name:"Owner Cinema",network:[{ts_fqdn:"source.tail123.ts.net",invite_url:"https://login.tailscale.com/admin/invite/consent_123"}],connected:false,connection_error:"sharing_peer_unavailable",diagnosis:diagnosis()}));
 h.c.setTimeout=fn=>{timers.push(fn);return timers.length;};h.c.clearTimeout=()=>{};
 h.m.state().status={...readyStatus(),host_setup:{...readyStatus().host_setup,tailscale:{login_name:"owner-b@example.com",dns_name:"cinema-b.tail222.ts.net",ipv4:"100.64.2.2"}}};
 await h.m.open("import");h.m.edit("text","cinema-connect-v1:AAAA");await h.m.save();
 assert.match(h.element.innerHTML,/while signed in to the Tailscale account owner-b@example.com/);assert.match(h.element.innerHTML,/sign out of Tailscale first or open the link in a private window/);
 assert.match(h.element.innerHTML,/Tailscale network, so this Cinema cannot reach it/);assert.match(h.element.innerHTML,/Technical details/);
 assert.equal(h.requests.filter(r=>r.path.endsWith("/sharing/imports")).length,0);
});
test("refused imports report the server's diagnosis instead of a generic failure",async()=>{
 const h=harness(async()=>reply({code:"sharing_peer_unavailable",message:"x",diagnosis:diagnosis({outcome:"refused",summary:"source.private.ts.net is reachable over Tailscale, but nothing accepts Cinema connections on its sharing port.",next_step:"Check the other Cinema."})},502));
 await assert.rejects(h.m.request("/sharing/imports",{method:"POST",body:{invitation:"test"}}),error=>/nothing accepts Cinema connections/.test(error.message)&&error.diagnosis.outcome==="refused");
});
test("the sharing activity log reads only its own bounded ring, newest first",async()=>{
 const h=harness(async()=>reply([{ts_ms:1000n,level:"INFO",target:"plurxd::sharing_host",message:"event-alpha"},{ts_ms:2000n,level:"WARN",target:"plurxd::sharing_diagnosis",message:"event-beta"}]));
 await vm.runInContext("sharingLoadLog()",h.c);
 assert.deepEqual(h.requests.map(r=>r.path),["/api/v1/system/logs?scope=sharing&level=info&limit=300"]);
 const html=h.element.innerHTML;assert.ok(html.indexOf("event-beta")>0&&html.indexOf("event-beta")<html.indexOf("event-alpha"));assert.match(html,/<strong>Problem<\/strong> event-beta/);assert.match(html,/Problems only/);
 await vm.runInContext("sharingLogFilter('warn')",h.c);assert.equal(h.requests.at(-1).path,"/api/v1/system/logs?scope=sharing&level=warn&limit=300");assert.equal(h.requests.length,2);
 await assert.rejects(h.m.request("/system/logs?scope=general&level=trace&limit=2000"),/Invalid management route/);
 await assert.rejects(h.m.request("/system/logs?scope=sharing&level=info&limit=300",{method:"POST",body:{}}),/Invalid management route/);
});

test("Libraries, Viewers and Source addresses editors render inside the row they belong to",async()=>{
 const active=exported();active.grant.state="active";
 const h=harness(async(path,options)=>{
  const base="/api/v1/sharing/imports/"+id;
  if(path==="/api/v1/sharing/imports")return reply({imports:[imported()]});
  if(path==="/api/v1/sharing/exports")return reply({exports:[active],next:null});
  if(path==="/api/v1/libraries")return reply([{id:large,name:"Movies",kind:"movies"}]);
  if(path==="/api/v1/users")return reply([{id:0n,username:"Current",is_admin:false}]);
  if(path===base+"/assignments")return reply({state:"active",import_id:id,server_id:server,catalogue_epoch:epoch,lifecycle_generation:large,expected_assignment_generation:large,assignments:[]});
  if(path===base+"/libraries")return reply({state:"active",import_id:id,server_id:server,catalogue_epoch:epoch,lifecycle_generation:large,expected_assignment_generation:large,libraries:[{library_id:"8",name:"Source Movies",kind:"movies",anime:false}]});
  return reply({manifest:{revision:large,endpoints:[endpoint]}});
 });
 const hidden=[];h.m.state().exports=[active];h.m.paint();
 for(const [mode,title] of [["matrix","Who can watch"],["endpoints","Source addresses"],["scope","Libraries to share"],["rotate","Replace credential"],["repair","Use a new invitation"]]){
  await h.m.open(mode,0);assert.equal(h.m.state().editor.ready,true,mode);
  if(!new RegExp("<h3>"+title+"</h3>").test(h.element.innerHTML))hidden.push(mode);
 }
 assert.deepEqual(hidden,[],"every opened editor is visible");
});

test("pairing approval uses the typed inline code, an exact generation and no retry",async()=>{
 const h=harness(async(path,options)=>listReply(path)||reply({updated:true,...(options.method==="GET"?{}:{})}));
 vm.runInContext("sharingApproveText('"+grant+"','AAAA aaaa AAAA aaaa')",h.c);await vm.runInContext("sharingApprove(0)",h.c);await settle(h);
 assert.equal(h.requests.some(r=>r.options.method==="POST"),false,"a wrong code sends nothing");
 vm.runInContext("sharingApproveText('"+grant+"','0123 4567 89AB cdef')",h.c);await vm.runInContext("sharingApprove(0)",h.c);await settle(h);
 const posts=h.requests.filter(r=>r.options.method==="POST");assert.equal(posts.length,1);assert.equal(posts[0].path,"/api/v1/sharing/exports/"+grant+"/approve");assert.equal(posts[0].options.body,'{"expected_mutation_generation":9007199254740993,"pairing_code":"0123456789abcdef"}');
 assert.equal(h.m.state().editor,null);assert.equal(h.m.state().flash,"Pairing approved. Whoever accepted it becomes a viewer, and can add others on their own Cinema.");
});

test("delete confirms inline then sends one exact DELETE per share kind without retry",async()=>{
 const active=exported();active.grant.state="active";
 const h=harness(async(path,options)=>options.method==="DELETE"?reply(path.includes("/exports/")?{revoked:true}:{disabled:true}):path==="/api/v1/sharing/exports"?reply({exports:[active],next:null}):listReply(path)||reply({}));
 h.m.state().exports=[active];vm.runInContext("sharingConfirm('import','"+id+"')",h.c);assert.match(h.element.innerHTML,/Delete “Source”\?/);assert.equal(h.requests.length,0);
 await vm.runInContext("sharingDelete('import','"+id+"')",h.c);
 vm.runInContext("sharingConfirm('export','"+grant+"')",h.c);assert.match(h.element.innerHTML,/Delete the share with Recipient\?/);await vm.runInContext("sharingDelete('export','"+grant+"')",h.c);
 const deletes=h.requests.filter(r=>r.options.method==="DELETE");assert.deepEqual(deletes.map(r=>r.path),["/api/v1/sharing/imports/"+id,"/api/v1/sharing/exports/"+grant]);assert.ok(deletes.every(r=>r.options.body===null));
 const failing=harness(async(path,options)=>options.method==="DELETE"?reply({message:"unavailable"},503):listReply(path)||reply({}));
 await vm.runInContext("sharingDelete('import','"+id+"')",failing.c);assert.equal(failing.requests.filter(r=>r.options.method==="DELETE").length,1);assert.match(failing.m.state().error,/unavailable/);
});

test("ended shares are dismissible notices and never rows",async()=>{
 const h=harness(async(path,options)=>options.method==="DELETE"?reply({disabled:true}):listReply(path)||reply({}));
 h.m.retire();h.m.panel({...h.data,sharingImports:{imports:[],ended:[{import:{...imported().import,state:"disabled"},pairing_code:"0123456789abcdef"}].map(r=>({id:r.import.id,source_name:"Gone Cinema"}))},sharingExports:{exports:[],next:null}});
 h.m.paint();assert.match(h.element.innerHTML,/The share from Gone Cinema ended\./);assert.doesNotMatch(h.element.innerHTML,/sharingOpen\('matrix'/);
 await vm.runInContext("sharingDelete('import','"+id+"')",h.c);assert.equal(h.requests.find(r=>r.options.method==="DELETE").path,"/api/v1/sharing/imports/"+id);assert.doesNotMatch(h.element.innerHTML,/The share from Gone Cinema ended/);
});

test("the page's own timer reads local names, viewers, assignments and the log once and never after retirement",async()=>{
 const base="/api/v1/sharing/imports/"+id,snapshot={state:"active",import_id:id,server_id:server,catalogue_epoch:epoch,lifecycle_generation:large,expected_assignment_generation:large,assignments:[{library_id:"8",user_ids:[0n]}]};
 const h=harness(async(path)=>reply(path==="/api/v1/libraries"?[{id:large,name:"Movies",kind:"movies"}]:path==="/api/v1/users"?[{id:0n,username:"Current",is_admin:false}]:path===base+"/assignments"?snapshot:path===base+"/libraries"?{...snapshot,libraries:[{library_id:"8",name:"Source Movies",kind:"movies",anime:false}]}:path.startsWith("/api/v1/system/logs")?[]:{})),timers=ownedTimers(h.c);
 h.m.panel({...h.data,sharingStatus:readyStatus()});assert.equal(h.requests.length,0,"nothing is read until the page timer runs");
 const timer=h.m.state().backgroundTimer;assert.ok(timer);await timers.run(timer);await settle(h);await new Promise(setImmediate);
 assert.deepEqual(h.requests.map(r=>r.path).sort(),["/api/v1/libraries","/api/v1/sharing/limits","/api/v1/system/logs?scope=sharing&level=info&limit=300","/api/v1/users",base+"/assignments",base+"/libraries"].sort());assert.ok(h.requests.every(r=>r.options.method==="GET"));
 assert.match(h.element.innerHTML,/Source Movies/);assert.match(h.element.innerHTML,/1 viewer/);
 const retired=harness(),pending=ownedTimers(retired.c);retired.m.panel({...retired.data,sharingStatus:readyStatus()});const late=retired.m.state().backgroundTimer;retired.m.retire();assert.equal(pending.pending.size,0);assert.equal(retired.requests.length,0);
});


test("the sharing switch saves both choices on change whatever the readiness, and shows a refused save",async()=>{
 const h=harness(async()=>reply({}));const writes=[];let reject=false;
 // Retiring the page clears secrets in its rows, so each open gets fresh rows.
 const fresh=(extra={})=>({...h.data,sharingImports:{imports:[imported()]},sharingExports:{exports:[exported()],next:null},...extra});
 h.c.cacheSettings=v=>v;h.c.render=()=>{h.c.rendered=(h.c.rendered||0)+1;};
 h.c.api=async(path,request)=>{writes.push([path,request.method,request.body]);if(reject)throw new Error("Write unavailable");return request.body;};
 // Readiness says nothing is ready; the switch never consults it.
 h.m.panel(fresh({developerReadiness:{items:[{id:"cinema_sharing",requirements:[{id:"network",status:"unmet",evidence:"No qualified network receipt."}]}]}}));
 for(const enabled of [false,true]){
  if(!h.m.state())h.m.panel(fresh());
  await h.c.sharingToggle(enabled);
  assert.equal(JSON.stringify(writes.at(-1)),JSON.stringify(["/settings","PUT",{sharing_enabled:enabled}]));
 }
 assert.equal(h.c.rendered,2,"the page reloads itself after each save");
 h.m.panel(fresh());reject=true;await h.c.sharingToggle(false);
 assert.equal(h.m.state().switchError,"Write unavailable");assert.match(h.element.innerHTML,/Write unavailable/);assert.equal(h.m.state().switchBusy,false);
 // Off shows the switch only.
 h.m.retire();h.m.panel(fresh({settings:{sharing_enabled:false}}));h.m.paint();
 assert.match(h.element.innerHTML,/role="switch" aria-checked="false"/);assert.doesNotMatch(h.element.innerHTML,/Tailscale connection|Invitations|Troubleshooting/);
});

test("a refused inline approval shows on its row and leaves no hidden editor that would stop refreshes",async()=>{
 const h=harness(async()=>reply({}));ownedTimers(h.c);
 const grantId=h.m.state().exports[0].grant.id;
 h.c.sharingApproveText(grantId,"aaaa aaaa aaaa aaaa");await h.c.sharingApprove(0);
 assert.equal(h.m.state().editor,null,"no editor is left open");
 assert.match(h.m.state().approveErrors[grantId],/Pairing code does not match/);
 assert.equal(h.requests.filter(r=>r.options.method==="POST").length,0,"a mismatched code is never sent");
 h.m.paint();assert.match(h.element.innerHTML,/role="alert">Pairing code does not match/);
 assert.match(h.element.innerHTML,new RegExp('id="sharing-approve-'+grantId+'"'),"the input is keyed by its grant, not its position");
});

test("Cinema's own Tailscale device asks for one sign-in and never for a host helper",()=>{
 const h=harness(),now=Date.now(),link="https://login.tailscale.com/a/1a2b3c";
 const model=status=>h.c.sharingTailscaleModel(status);
 const signIn=model({node_id:"node-a",host_setup:{state:"node_sign_in_required",own_node:true,sign_in_url:link,checked_at_ms:now},network_authorization:{configured:false}});
 assert.equal(signIn.blocked,true);
 assert.match(signIn.steps.join(" "),/Link your Tailscale account/);
 assert.ok(signIn.steps.join(" ").includes(`href="${link}"`));
 assert.doesNotMatch(JSON.stringify(signIn),/install-sharing-host|Docker host needs/);
 const forged=model({node_id:"node-a",host_setup:{state:"node_sign_in_required",own_node:true,sign_in_url:"https://evil.example/a",checked_at_ms:now}});
 assert.doesNotMatch(forged.steps.join(" "),/evil\.example/);
 const locked=model({node_id:"node-a",host_setup:{state:"tailnet_locked",own_node:true,checked_at_ms:now}});
 assert.match(locked.steps.join(" "),/tailscale lock sign/);
 const ready=model({...readyStatus(now),host_setup:{state:"ready",own_node:true,legacy_host_component:true,key_expiry:"2027-06-01T00:00:00Z",tailscale_online:true,checked_at_ms:now}});
 const checks=ready.checks.join(" ");
 assert.match(checks,/Cinema&#39;s own Tailscale device is running|Cinema's own Tailscale device is running/);
 assert.match(checks,/uninstall-sharing-host/);
 assert.match(checks,/Expires 2027-06-01/);
 const off=model({node_id:"node-a",host_setup:{state:"disabled",own_node:true,checked_at_ms:now}});
 assert.match(off.steps.join(" "),/sharingRemoveOwnNode\(\)/);
 const native=model({node_id:"node-a",host_setup:{state:"disabled",checked_at_ms:now}});
 assert.doesNotMatch(JSON.stringify(native),/sharingRemoveOwnNode/);
});
test("the connection choice appears only where there is one and never before a confirmation",async()=>{
 const h=harness(async()=>reply({updated:true})),now=Date.now();
 const card=setup=>{h.m.state().status={...readyStatus(now),host_setup:{state:"ready",tailscale_online:true,checked_at_ms:now,...setup}};return h.c.sharingRouteHTML(h.m.state());};
 assert.equal(card({}),"","an older server has no choice to show");
 assert.equal(card({route:"own_node",own_node:true,container:true}),"","a container has none");
 assert.match(card({route:"host",own_node_available:true}),/Use Cinema's own device/);
 assert.doesNotMatch(card({route:"host"}),/Use Cinema's own device/,"a build without its own Tailscale does not offer it");
 assert.match(card({route:"own_node",own_node:true,switching:true}),/keeps using this computer's Tailscale/);
 const during=card({route:"own_node",own_node:true,retiring:"mac.tail1.ts.net"});
 assert.match(during,/mac\.tail1\.ts\.net/);assert.match(during,/New device link/);assert.match(during,/End old connection/);
 assert.doesNotMatch(card({route:"own_node",own_node:true,retiring:"<img src=x>"}),/<img/);
 card({route:"host",own_node_available:true});
 h.c.sharingConfirm("route","own_node");
 assert.match(h.c.sharingRouteHTML(h.m.state()),/accepts one new Tailscale link/);
 assert.equal(h.requests.filter(r=>r.options.method==="PUT").length,0);
 await h.c.sharingSetRoute("own_node");await settle(h);
 const put=h.requests.find(r=>r.options.method==="PUT");
 assert.equal(put.path,"/api/v1/sharing/route");assert.equal(put.options.body,'{"route":"own_node"}');
});
test("a switch in progress blocks nothing and cancelling it does not claim a lost connection",()=>{
 const h=harness(async()=>reply({})),now=Date.now();
 const setup={state:"node_sign_in_required",own_node:true,route:"own_node",switching:true,checked_at_ms:now};
 const m=h.c.sharingTailscaleModel({...readyStatus(now),host_setup:setup});
 assert.equal(m.blocked,false);assert.match(m.title,/Moving/);assert.ok(m.steps.length,"the sign-in steps stay");
 assert.equal(h.c.sharingTailscaleModel({...readyStatus(now),host_setup:{...setup,switching:false}}).blocked,true);
 const s=h.m.state();s.status={...readyStatus(now),host_setup:setup};h.c.sharingConfirm("route","host");
 const html=h.c.sharingRouteHTML(s);assert.match(html,/nobody needs a new link/);assert.doesNotMatch(html,/lose the connection/);
});
test("a new device link is offered for Cinema's own device and only a Tailscale invite link is shown",async()=>{
 let url="https://login.tailscale.com/admin/invite/abc123";
 const h=harness(async path=>/device-links$/.test(path)?reply({shares:[{ts_fqdn:"cinema-own.tail1.ts.net",invite_url:url}],accepted:[]}):listReply(path)||reply({}));
 const s=h.m.state(),id=s.exports[0].grant.id;
 // Going back to the computer's Tailscale needs new links as well.
 s.status={...readyStatus(),host_setup:{state:"ready",route:"host"}};
 assert.equal(h.c.sharingOffersDeviceLinks(s),true);
 s.status.host_setup={state:"ready",route:"own_node",own_node:true,switching:true};
 assert.equal(h.c.sharingOffersDeviceLinks(s),false);
 s.status.host_setup={state:"ready",route:"own_node",own_node:true};
 assert.equal(h.c.sharingOffersDeviceLinks(s),true);
 await h.c.sharingDeviceLinks(id);
 assert.match(h.c.sharingDeviceLinksHTML(h.m.state(),id,"Friend"),/admin\/invite\/abc123/);
 assert.equal(h.c.sharingDeviceLinksHTML(h.m.state(),"other","Friend"),"");
 url="https://evil.example/admin/invite/abc123";
 await h.c.sharingDeviceLinks(id);
 assert.doesNotMatch(h.c.sharingDeviceLinksHTML(h.m.state(),id,"Friend"),/evil/);
});
test("Removing Cinema's Tailscale device uses only its fixed admin route",async()=>{
 const h=harness(async(path,options)=>path==="/api/v1/sharing/own-node"&&options.method==="DELETE"?reply({device_removed:true}):listReply(path)||reply({}));
 h.c.confirm=()=>true;
 await h.c.sharingRemoveOwnNode();await settle(h);
 assert.ok(h.requests.some(r=>r.path==="/api/v1/sharing/own-node"&&r.options.method==="DELETE"));
 assert.equal(h.m.state().flash,"Cinema's Tailscale device was removed.");
});

const nodeRow=(node_id,name,over={})=>({node_id,name,is_self:false,reachable:true,holds_key:false,setup_state:"ready",tailscale_online:true,tailscale:{dns_name:name+".tail111.ts.net",ipv4:"100.64.0.1",login_name:"a@example.com",tailnet:"tail111.ts.net"},message:null,...over});
function clusterStatus(self,authorization={}){return {...readyStatus(),node_id:self,network_authorization:{configured:true,scope:"cluster",node_id:self,holder_node_id:"node-a",holder_reachable:true,tailnet:"tail111.ts.net",shares:[],stranded:[],...authorization}};}
function clusterHarness(nodes,fetcher){
 const h=harness(async(path,options)=>path.endsWith("/sharing/nodes")?reply({nodes}):fetcher?fetcher(path,options):reply({}));
 h.c.SERVER={cluster_enabled:true};return h;
}
const loadNodes=h=>vm.runInContext("sharingLoadNodes()",h.c);
const accountRow=html=>html.match(/<li[^>]*>(?:(?!<\/li>).)*Invites to other Tailscale accounts(?:(?!<\/li>).)*<\/li>/)[0];

test("a cluster shows one account row for every server and one row per server device",async()=>{
 const rows=[nodeRow("node-a","alpha",{holds_key:true,is_self:true}),nodeRow("node-b","beta",{reachable:false,tailscale:null})];
 const shares=[{invitation_id:id,created_at_ms:2n,shares:[{device:"alpha.tail111.ts.net",accepted:false}]}];
 const pages=[];
 for(const self of ["node-a","node-b"]){
  const h=clusterHarness(rows);h.m.panel({...h.data,sharingStatus:clusterStatus(self,{shares})});await loadNodes(h);
  pages.push(h.element.innerHTML);
 }
 assert.equal(accountRow(pages[0]),accountRow(pages[1]));assert.match(accountRow(pages[0]),/the key is kept on alpha/);
 assert.match(pages[0],/This page/);assert.match(pages[0],/Keeps the account key/);assert.match(pages[0],/alpha\.tail111\.ts\.net \(100\.64\.0\.1\)/);
 assert.match(pages[0],/Latest invitation: share not accepted yet/);assert.match(pages[0],/Could not be reached/);
});
test("an unreachable key keeper and stranded records read plainly and a record is discarded after confirmation",async()=>{
 let stranded=[{invitation_id:id,created_at_ms:1000n,tailnet:"old.ts.net",devices:["alpha.old.ts.net"]}];
 const h=clusterHarness([nodeRow("node-a","alpha")],async(path,options)=>{
  if(options.method==="DELETE"){stranded=[];return reply({discarded:true});}
  if(path.endsWith("/sharing/status"))return reply({listener:"listening",node_id:"node-b"});
  if(path.endsWith("/network-authorization"))return reply(clusterStatus("node-b",{stranded}).network_authorization);
  return listReply(path)||reply({manifest:null});
 });
 h.m.panel({...h.data,sharingStatus:clusterStatus("node-b",{holder_reachable:false,stranded})});await loadNodes(h);
 assert.match(h.element.innerHTML,/alpha, the server that keeps the key, can't be reached\./);assert.match(h.element.innerHTML,/The cluster's account link needs attention/);
 assert.match(h.element.innerHTML,/made under the Tailscale account old\.ts\.net/);
 vm.runInContext("sharingConfirm('stranded','"+id+"')",h.c);assert.equal(h.requests.some(r=>r.options.method==="DELETE"),false);assert.match(h.element.innerHTML,/Discard this record\?/);
 await vm.runInContext("sharingDiscardStranded('"+id+"')",h.c);
 assert.equal(h.requests.find(r=>r.options.method==="DELETE").path,"/api/v1/sharing/network-authorization/stranded/"+id);
 assert.equal(h.m.state().error,"");assert.doesNotMatch(h.element.innerHTML,/Old Tailscale share record/);
});
test("a server without the server list keeps the earlier cluster card",async()=>{
 const h=harness(async()=>new Response("",{status:404}));h.c.SERVER={cluster_enabled:true};
 h.m.panel({...h.data,sharingStatus:readyStatus()});await loadNodes(h);
 assert.doesNotMatch(h.element.innerHTML,/Servers in this cluster/);assert.match(h.element.innerHTML,/shared by the whole cluster/);assert.match(h.element.innerHTML,/Invites to other Tailscale accounts/);
});

const buttonDisabled=(html,label)=>new RegExp('<button[^>]* disabled[^>]*>'+label+'</button>').test(html);
const downStatus=(authorization,setup={})=>({...clusterStatus("node-c",authorization),host_setup:{state:"tailscale_missing",checked_at_ms:Date.now(),...setup}});
async function clusterPage(nodes,status){const h=clusterHarness(nodes);h.m.panel({...h.data,sharingStatus:status});await loadNodes(h);return h;}

test("a cluster creates invitations through any ready server while accepting needs this one",async()=>{
 const h=await clusterPage([nodeRow("node-c","gamma",{is_self:true,setup_state:"tailscale_missing",tailscale_online:null,tailscale:null}),nodeRow("node-a","alpha")],downStatus());
 let html=h.element.innerHTML;
 assert.equal(buttonDisabled(html,"Create invitation"),false);assert.equal(buttonDisabled(html,"Accept invitation"),true);
 assert.match(html,/needs Tailscale connected on this server\. Open alpha to do that\./);
 const none=await clusterPage([nodeRow("node-a","alpha",{tailscale_online:false})],downStatus());
 assert.equal(buttonDisabled(none.element.innerHTML,"Create invitation"),true);
 const unknown=clusterHarness([]);const before=unknown.m.panel({...unknown.data,sharingStatus:downStatus()});assert.equal(buttonDisabled(before,"Create invitation"),true);
 const alone=harness();assert.equal(buttonDisabled(alone.m.panel({...alone.data,sharingStatus:downStatus()}),"Create invitation"),true);
});
test("an unsigned device never asks for a second account link in a cluster that has one",async()=>{
 const link="https://login.tailscale.com/a/abc",setup={state:"node_sign_in_required",own_node:true,sign_in_url:link};
 const nodes=[nodeRow("node-a","alpha")];
 const up=(await clusterPage(nodes,downStatus({},setup))).element.innerHTML;
 assert.match(up,/alpha, the server that keeps the key, signs this server's device in by itself\. This usually takes under a minute\./);assert.doesNotMatch(up,/Link your Tailscale account/);assert.match(up,/Or <a href="https:\/\/login\.tailscale\.com\/a\/abc"/);
 const gone=(await clusterPage(nodes,downStatus({holder_reachable:false},setup))).element.innerHTML;
 assert.match(gone,/alpha, the server that keeps the key, can't be reached, so it can't sign/);assert.doesNotMatch(gone,/Link your Tailscale account/);assert.match(gone,/You can <a href=/);
 const none=(await clusterPage(nodes,downStatus({configured:false,holder_node_id:null,holder_reachable:false},setup))).element.innerHTML;
 assert.match(none,/Link your Tailscale account/);assert.match(none,/Not set up\. Only needed/);assert.doesNotMatch(none,/keeps the key, can't be reached/);
});
test("an unreachable server takes a name the app already holds and otherwise shows its id",async()=>{
 const gone=nodeRow("node-b","node-b",{reachable:false,holds_key:null,setup_state:null,tailscale_online:null,tailscale:null});
 const h=await clusterPage([gone],clusterStatus("node-a",{holder_node_id:"node-b",holder_reachable:false}));
 assert.match(h.element.innerHTML,/<h4>node-b /);assert.match(h.element.innerHTML,/node-b, the server that keeps the key/);
 vm.runInContext("SETTINGS_DATA.cluster={nodes:[{node_id:'node-b',hostname:'beta'}]};sharingPaint()",h.c);
 assert.match(h.element.innerHTML,/<h4>beta /);assert.match(h.element.innerHTML,/beta, the server that keeps the key/);assert.equal(h.requests.length,1);
});
test("an unreadable cluster answer is not reported as not set up",async()=>{
 const h=harness(async(path)=>path.endsWith("/network-authorization")?reply({code:"sharing_authority_unavailable",message:"sharing authority unavailable"},503):path.endsWith("/sharing/status")?reply({node_id:"node-a",listener:"listening",host_setup:{state:"ready",tailscale_online:true,checked_at_ms:BigInt(Date.now())}}):listReply(path)||reply({manifest:null}));
 const status=await h.m.read("/sharing/status"),html=h.m.panel({...h.data,sharingStatus:status});
 assert.match(html,/Could not be checked right now/);assert.doesNotMatch(html,/Not set up\./);
});
test("stranded device names show and each refused discard reads plainly",async()=>{
 const stranded=[{invitation_id:id,created_at_ms:1000n,tailnet:null,devices:[{id:"dev-1",name:"alpha.old.ts.net"},{id:"dev-2",name:null}]}];
 for(const [status,code,text] of [[404,"sharing_not_found",/already gone/],[409,"sharing_network_not_stranded",/so it was kept/],[409,"sharing_network_authorization_required",/missing or no longer works, so the record was kept/],[503,"sharing_authority_unavailable",/store is away/]]){
  const h=clusterHarness([nodeRow("node-a","alpha")],async(path,options)=>options.method==="DELETE"?reply({code,message:"store is away"},status):path.endsWith("/sharing/status")?reply({node_id:"node-a",listener:"listening"}):path.endsWith("/network-authorization")?reply(clusterStatus("node-a",{stranded}).network_authorization):listReply(path)||reply({manifest:null}));
  h.m.panel({...h.data,sharingStatus:clusterStatus("node-a",{stranded})});await loadNodes(h);assert.match(h.element.innerHTML,/alpha\.old\.ts\.net, dev-2/);
  await vm.runInContext("sharingDiscardStranded('"+id+"')",h.c);assert.match(h.m.state().error,text,code);assert.doesNotMatch(h.element.innerHTML,/Record discarded/);
 }
});
test("a read worker's refusal of a change is readable",async()=>{
 const h=harness(async()=>reply({code:"learner_route_ineligible",message:"this non-voting learner serves only bounded catalogue reads"},503));
 await assert.rejects(h.m.request("/sharing/invitations",{method:"POST",body:{}}),/non-voting read worker, so it can’t change sharing\. Open a voting server/);
});

test("a refused or failing key is never reported as not set up",async()=>{
 for(const [patch,text] of [[{observation_error:"sharing_network_authorization_required"},/Tailscale refused the saved API key\. It may have expired\./]]){
  const html=(await clusterPage([nodeRow("node-a","alpha")],clusterStatus("node-a",{configured:false,holder_reachable:false,...patch}))).element.innerHTML;
  assert.match(accountRow(html),text);assert.doesNotMatch(html,/Not set up\./);
 }
});
test("copying diagnostics keeps the Tailscale message on screen and only copies the cleanup code and status",async()=>{
 const message="Device cinema-den belongs to viewer@example.invalid";
 const status=clusterStatus("node-a",{pending_cleanup:1n,last_error:"sharing_network_unavailable",last_error_status:400n,last_error_message:message});
 status.host_setup.checked_at_ms=BigInt(Date.now());
 const h=await clusterPage([nodeRow("node-a","alpha")],status);
 let copied;
 h.c.navigator={clipboard:{writeText:async text=>{copied=text;}}};
 await vm.runInContext("sharingCopyDiagnostics()",h.c);
 const account=JSON.parse(copied).status.network_authorization;
 assert.equal(account.last_error_status,400);
 assert.equal(account.last_error,"sharing_network_unavailable");
 assert.doesNotMatch(copied,/cinema-den|viewer@example/);
 assert.ok(h.element.innerHTML.includes(message));
 assert.match(h.element.innerHTML,/Review.*before sharing/);
});
test("ended shares that stay at Tailscale have their own row with its answer, never an invitation problem",async()=>{
 const cleanupRow=html=>html.match(/<li[^>]*>(?:(?!<\/li>).)*Removing ended shares(?:(?!<\/li>).)*<\/li>/)?.[0];
 const page=async patch=>(await clusterPage([nodeRow("node-a","alpha")],clusterStatus("node-a",patch))).element.innerHTML;
 let html=await page({last_error:"sharing_network_unavailable",last_error_status:400n,last_error_message:"invalid <invite>."});
 assert.match(cleanupRow(html),/“invalid &lt;invite>” \(HTTP 400\)\. New invitations are not affected/);
 assert.match(accountRow(html),/Ready · your Tailscale account is linked/);assert.match(html,/Removing ended shares needs attention\./);
 html=await page({last_error:"sharing_network_authorization_required",last_error_status:403n,last_error_message:"not yours"});
 assert.match(cleanupRow(html),/“not yours” \(HTTP 403\)/);assert.doesNotMatch(cleanupRow(html),/saved API key/);
 html=await page({last_error:"sharing_network_authorization_required",last_error_status:401n});assert.match(cleanupRow(html),/refused the saved API key/);
 html=await page({last_error:"sharing_authority_unavailable"});assert.match(cleanupRow(html),/\(sharing authority unavailable\)/);
 html=await page({configured:false,holder_node_id:null,holder_reachable:false,last_error:"sharing_network_authorization_required"});
 assert.match(cleanupRow(html),/needs a Tailscale API key to remove them\..*Link account/);assert.match(accountRow(html),/Not set up\./);
 html=await page({observation_error:"sharing_network_authorization_required",last_error:"sharing_network_authorization_required"});
 assert.equal(cleanupRow(html),undefined);assert.match(accountRow(html),/refused the saved API key/);
});
test("an unreachable key keeper is named on create, discard and status without asking to link an account",async()=>{
 const stranded=[{invitation_id:id,created_at_ms:null,tailnet:null,devices:[]}];
 const refusal=()=>reply({code:"sharing_network_holder_unreachable",message:"raw"},503);
 const h=clusterHarness([nodeRow("node-a","alpha")],async(path,options)=>{
  if(path.endsWith("/libraries"))return reply([{id:large,name:"Movies",kind:"movies"}]);
  if(path.endsWith("/sharing/endpoints"))return reply({manifest:{revision:1n,endpoints:[endpoint]}});
  if(options.method!=="GET")return refusal();
  if(path.endsWith("/network-authorization"))return refusal();
  return path.endsWith("/sharing/status")?reply({node_id:"node-b",listener:"listening"}):listReply(path)||reply({});
 });
 h.m.panel({...h.data,sharingStatus:clusterStatus("node-b",{stranded})});await loadNodes(h);
 await h.m.open("invite");h.m.select(0,true);await h.m.save();
 assert.equal(h.m.state().editor.error,"alpha, the server that keeps the key, can’t be reached, so no invitation was created. Try again when it is back.");
 const read=await h.m.read("/sharing/status");assert.equal(read.network_authorization_error,"alpha, the server that keeps the key, can’t be reached. Try again when it is back.");
 h.m.state().editor=null;
 await vm.runInContext("sharingDiscardStranded('"+id+"')",h.c);
 assert.equal(h.m.state().error,"alpha, the server that keeps the key, can’t be reached, so the record was kept. Try again when it is back.");
});
test("a departed key keeper says Cinema clears it instead of waiting for it",async()=>{
 const setup={state:"node_sign_in_required",own_node:true,sign_in_url:"https://login.tailscale.com/a/abc"};
 const html=(await clusterPage([nodeRow("node-c","gamma",{is_self:true})],downStatus({holder_in_cluster:false,holder_reachable:false},setup))).element.innerHTML;
 assert.match(accountRow(html),/has left the cluster\. Cinema clears this by itself within about ten minutes; then the account key can be linked again on any server\./);
 assert.doesNotMatch(html,/wait until it is back|Link your Tailscale account|can't be reached/);assert.match(html,/Or <a href=/);
});
test("each stranded reason says what to check, and a missing reason means another account",async()=>{
 const row=(n,patch)=>({invitation_id:n+"0000000-0000-4000-8000-000000000000",created_at_ms:null,tailnet:null,devices:[],...patch});
 const stranded=[row(1,{tailnet:"old.ts.net"}),row(2,{reason:"unknown_outcome",devices:[{id:"dev-1",name:"alpha.old.ts.net"}]}),row(3,{reason:"unreadable"}),row(4,{reason:"other_account"})];
 const html=(await clusterPage([nodeRow("node-a","alpha")],clusterStatus("node-a",{stranded}))).element.innerHTML;
 assert.equal(html.match(/This Cinema cannot remove it with the linked account\./g).length,2);
 assert.match(html,/never learned whether it happened, so the share may or may not exist\. In the Tailscale admin console, check the sharing of alpha\.old\.ts\.net, then discard this record\./);
 assert.match(html,/Cinema can't read this stored record\. Discarding it is safe for Cinema/);assert.doesNotMatch(html,/Created |Invalid Date|null/);
});
test("a rate limited discard asks for a moment",async()=>{
 const h=clusterHarness([],async(path,options)=>options.method==="DELETE"?reply({code:"sharing_handoff_rate_limited"},503):listReply(path)||reply({}));
 await vm.runInContext("sharingDiscardStranded('"+id+"')",h.c);assert.equal(h.m.state().error,"Wait a couple of seconds and try again.");
});
test("a new device link is made only after a confirmation that names what it cancels",async()=>{
 const h=harness(async path=>/device-links$/.test(path)?reply({shares:[],accepted:[]}):listReply(path)||reply({}));
 const s=h.m.state(),id=s.exports[0].grant.id;
 s.status={...readyStatus(),host_setup:{state:"ready",route:"own_node",own_node:true}};
 s.exports[0].grant.state="active";
 const before=h.c.sharingExportsHTML(s);
 assert.match(before,new RegExp(`sharingConfirm\\('links','${id}'\\)`));
 assert.doesNotMatch(before,/sharingDeviceLinks\('/,"no click makes a link without the confirmation");
 h.c.sharingConfirm("links",id);
 const asking=h.c.sharingExportsHTML(h.m.state());
 assert.match(asking,/haven't accepted stops working/);assert.match(asking,new RegExp(`sharingDeviceLinks\\('${id}'\\)`));
 assert.equal(h.requests.filter(r=>/device-links$/.test(r.path)).length,0);
 await h.c.sharingDeviceLinks(id);
 assert.equal(h.m.state().confirm,null);
 assert.equal(h.requests.filter(r=>/device-links$/.test(r.path)).length,1);
});
test("ending the old connection does not claim its Tailscale shares are already gone, and an unreadable choice does not claim a lost connection",async()=>{
 const h=harness(async()=>reply({retired:true})),now=Date.now();
 const s=h.m.state();
 s.status={...readyStatus(now),host_setup:{state:"ready",route:"own_node",own_node:true,retiring:"mac.tail1.ts.net",checked_at_ms:now}};
 await h.c.sharingRetireRoute();await settle(h);
 assert.match(h.m.state().flash,/within a minute/);assert.match(h.m.state().flash,/Tailscale admin console/);
 assert.doesNotMatch(h.m.state().flash,/was ended/);
 h.m.state().status={...readyStatus(now),host_setup:{state:"unavailable",route:"unresolved",own_node_available:true,checked_at_ms:now}};
 h.c.sharingConfirm("route","host");
 const html=h.c.sharingRouteHTML(h.m.state());
 assert.match(html,/If this server used this computer's Tailscale before, nobody needs a new link/);
});
test("an invitation offers an older recipient four addresses only when this Cinema has more",async()=>{
  for(const count of [4,6]){
    const bodies=[],rows=Array.from({length:count},(_,i)=>({...endpoint,ts_fqdn:`node${i}.private.ts.net`}));
    const h=harness(async(path,options)=>{
      if(path==="/api/v1/libraries")return reply([{id:7n,name:"Films",kind:"movies"}]);
      if(path==="/api/v1/sharing/endpoints")return reply({manifest:{revision:3n,endpoints:rows}});
      if(options.method==="POST"){bodies.push(JSON.parse(options.body));return reply({id,invitation:"cinema-share-v1:Zml4dHVyZQ",expires_at_ms:Date.now()+1000});}
      return listReply(path)||reply({});
    });
    h.m.panel(h.data);await h.c.sharingOpen("invite");await settle(h);
    const older="The other Cinema is an older version";
    assert.equal(h.m.panel(h.data).includes(older),count>4);
    for(const checked of [false,true]){
      if(checked){await h.c.sharingOpen("invite");await settle(h);}
      h.c.sharingSelect(0,true);h.c.sharingOlderRecipient(checked);await h.c.sharingSave();await settle(h);
    }
    assert.deepEqual(bodies.map(b=>b.older_recipient),[undefined,count>4?true:undefined]);
  }
});

test("share limits preserve the exact generation and require reload after conflict",async()=>{
 const maximum=18446744073709551614n;
 const defaults={source_default:{max_height:1080n},receiver_default:{}};
 const original={limits:null,effective:{},generation:maximum,source_limits:"unknown"};
 const h=harness(async(path,options)=>{
   if(options.method==="PUT")return reply({code:"conflict"},409);
   if(path==="/api/v1/sharing/limits")return reply(defaults);
   return reply({...original,generation:maximum+1n});
 });
 const s=h.m.state(),key="imports/"+id;
 s.limitRows=new Map([["defaults",defaults],[key,original]]);
 h.c.sharingOpenLimits(key);
 const submit=()=>h.c.sharingSaveLimits({preventDefault(){},currentTarget:{elements:{scope:{value:"default"}}}},key);
 await submit();
 assert.equal(h.requests[0].path,"/api/v1/sharing/imports/"+id+"/limits");
 assert.equal(h.requests[0].options.body,'{"generation":18446744073709551614,"limits":null}');
 assert.match(s.editor.error,/changed this share/);
 assert.equal(s.editor.ready,false);
 await submit();
 assert.equal(h.requests.length,1);
 await h.c.sharingReloadLimits();
 assert.equal(s.editor.generation,maximum+1n);
 assert.equal(s.editor.ready,true);
});
test("limits distinguish an older source from an unrestricted one and escape its name",()=>{
 const h=harness(),s=h.m.state(),key="imports/"+id;
 const data={limits:null,effective:{},generation:large,source_limits:"unknown"};
 s.limitRows=new Map([["defaults",{source_default:{},receiver_default:{max_bitrate_kbps:40000n}}],[key,data]]);
 const row=()=>h.c.sharingLimitsRow(s,key,"<script>");
 assert.match(row(),/older version/);
 assert.doesNotMatch(row(),/Link|Your limits/);
 assert.doesNotMatch(row(),/<script>|No limits/);
 data.source_limits={};
 assert.match(row(),/No limits/);
 assert.match(row(),/Not measured yet/);
 assert.match(h.c.sharingLimitsCard(s),/Playback limits/);
});

test("switches inherit an unset value and source-only fields stay out of receiver limits",()=>{
 const h=harness(),c=h.c;
 const defaults={max_height:1080n,max_streams:4n,allow_hdr:false};
 const editor=c.sharingLimitFields({},false,defaults);
 assert.match(editor,/Use my default .1080p./);
 assert.doesNotMatch(editor,/max_streams|when_over_limit/);
 const panel={querySelectorAll:q=>q==="[data-limit]"?
   [{dataset:{limit:"allow_hdr",inherited:"true"}},{dataset:{limit:"allow_dolby_vision",inherited:"false"},getAttribute:()=>"false"}]:
   [{name:"max_height",value:""},{name:"max_bitrate_kbps",value:"12000"}]};
 assert.equal(c.sharingJSONString(c.sharingLimitValues(panel)),'{"max_bitrate_kbps":12000,"allow_dolby_vision":false}');
});

test("unspecified HDR flags stay absent and the 1080p conversion note requires encoder evidence",()=>{
 const h=harness(),s=h.m.state();
 const tags=h.c.sharingLimitBadges({max_height:1080n,max_bitrate_kbps:12000n});
 assert.doesNotMatch(tags,/HDR|>DV</);
 assert.match(h.c.sharingLimitBadges({allow_hdr:true,allow_dolby_vision:false}),/>HDR<.*off.*>DV</);
 s.limitRows=new Map([["defaults",{source_default:{allow_dolby_vision:true},receiver_default:{}}]]);
 assert.doesNotMatch(h.c.sharingLimitsCard(s),/This server has none/);
 s.hardwareEncoder=false;
 assert.match(h.c.sharingLimitsCard(s),/This server has none/);
});

test("limits refresh discovers active shares and preserves an open generation",async()=>{
 const defaults={source_default:{},receiver_default:{}};
 const h=harness(async path=>reply(path.endsWith("/sharing/limits")?defaults:{effective:{},generation:4n}));
 const s=h.m.state(),key="imports/"+id;
 s.limitRows=new Map([["defaults",defaults],[key,{effective:{},generation:3n}]]);
 h.c.sharingOpenLimits(key);
 const editor=s.editor;
 s.imports=[imported()];
 s.exports=[{...exported(),grant:{...exported().grant,state:"active"}}];
 await Promise.all([h.c.sharingLoadLimits(s),h.c.sharingLoadLimits(s)]);
 assert.equal(s.limitRows.get("exports/"+grant)?.generation,4n);
 assert.equal(s.editor,editor);
 assert.equal(s.editor.generation,3n);
 assert.equal(h.requests.length,1);
});

test("effective summaries include inherited denials and source stream limits",()=>{
 const h=harness(),s=h.m.state(),key="imports/"+id;
 const data={limits:null,effective:{allow_hdr:false},generation:large,source_limits:{max_streams:2}};
 s.limitRows=new Map([["defaults",{source_default:{},receiver_default:{allow_hdr:false}}],[key,data]]);
 const row=()=>h.c.sharingLimitsRow(s,key,"Friend");
 assert.match(row(),/2 streams/);
 assert.match(row(),/off[^>]*>HDR/);
 assert.doesNotMatch(row(),/No limit/);
 data.limits={max_bitrate_kbps:12000};
 data.effective.max_bitrate_kbps=12000;
 assert.match(row(),/12 Mb\/s.*off[^>]*>HDR/s);
 assert.match(h.c.sharingLimitBadges({allow_dv_processing:false}),/off[^>]*>DV processing/);
});
