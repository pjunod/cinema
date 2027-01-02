"use strict";
// Management keeps wire integers exact. This parser is deliberately separate
// from ordinary Local browse JSON: Source IDs remain quoted decimal strings.
function sharingJSON(text){
  let i=0,nodes=0;
  const fail=()=>{throw new Error("Invalid Sharing JSON");};
  const ws=()=>{while(/[ \t\r\n]/.test(text[i]||"x"))i++;};
  function value(depth){
    if(depth>32||++nodes>1000000)fail(); ws(); const c=text[i];
    if(c==='"'){
      const start=i++; let escaped=false;
      while(i<text.length){const ch=text[i++];if(ch==='"'&&!escaped)return JSON.parse(text.slice(start,i));if(ch==='\\'&&!escaped)escaped=true;else escaped=false;}
      return fail();
    }
    if(c==='['){i++;const a=[];ws();if(text[i]===']'){i++;return a;}while(true){a.push(value(depth+1));ws();if(text[i]===']'){i++;return a;}if(text[i++]!==',')fail();}}
    if(c==='{'){
      i++;const o=Object.create(null);ws();if(text[i]==='}'){i++;return o;}
      while(true){ws();if(text[i]!=='"')fail();const k=value(depth+1);if(Object.hasOwn(o,k))fail();ws();if(text[i++]!==':')fail();o[k]=value(depth+1);ws();if(text[i]==='}'){i++;return o;}if(text[i++]!==',')fail();}
    }
    if(text.startsWith("true",i)){i+=4;return true;}if(text.startsWith("false",i)){i+=5;return false;}if(text.startsWith("null",i)){i+=4;return null;}
    const m=/^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?/.exec(text.slice(i));
    if(!m) return fail();i+=m[0].length;
    if(!/[.eE]/.test(m[0])){if(m[0].length>21)fail();return BigInt(m[0]);}
    const number=Number(m[0]);if(!Number.isFinite(number))fail();return number;
  }
  const result=value(0);ws();if(i!==text.length)fail();return result;
}
function sharingJSONString(value){
  if(typeof value==="bigint")return sharingInteger(value,0n).toString();
  if(value===null||typeof value==="string"||typeof value==="boolean")return JSON.stringify(value);
  if(Array.isArray(value))return "["+value.map(sharingJSONString).join(",")+"]";
  if(value&&typeof value==="object")return "{"+Object.entries(value).map(([k,v])=>{
    // C5 generations are unsigned. Other management integers remain signed.
    if(k==="generation"&&typeof v==="bigint"&&v>=0n&&v<=18446744073709551615n)return '"generation":'+v;
    return JSON.stringify(k)+":"+sharingJSONString(v);
  }).join(",")+"}";
  throw new Error("Sharing requests require exact typed values");
}
function sharingInteger(v,min=1n){if(typeof v!=="bigint"||v<min||v>9223372036854775807n)throw new Error("Invalid Sharing integer");return v;}
function sharingUUID(v){if(!sharedCatalogueUuid(v))throw new Error("Invalid Sharing identifier");return v;}
function sharingIds(rows){if(!Array.isArray(rows)||rows.length>64||new Set(rows).size!==rows.length||rows.some(v=>!sharedCatalogueId(v)))throw new Error("Invalid Source library scope");return rows;}
function sharingCode(v){if(typeof v!=="string"||!/^[0-9a-f]{16}$/.test(v))throw new Error("Enter the exact 16-character pairing code from the importing Cinema");return v;}
function sharingInvitation(v){if(typeof v!=="string"||!/^(?:cinema-share-v1:[A-Za-z0-9_-]{1,32768}|cinema-connect-v1:[A-Za-z0-9_-]{1,65535})$(?![\s\S])/.test(v))throw new Error("Paste a valid Cinema invitation");return v;}
function sharingFriendlyName(value,optional=false){
  if(typeof value!=="string")throw new Error("Enter a share name");
  const name=value.trim();
  if((!optional&&!name)||new TextEncoder().encode(name).length>128||/[\u0000-\u001f\u007f-\u009f]/.test(name))throw new Error("Use a share name of up to 128 bytes without control characters");
  return name;
}
function sharingIPv6(v){
  if(typeof v!=="string"||! /^[0-9a-fA-F:]+$/.test(v)||v.split("::").length>2)throw new Error("Invalid private Tailnet IPv6");
  const halves=v.split("::"),parts=halves.map(h=>h?h.split(":"):[]);
  if(parts.flat().some(s=>! /^[0-9a-fA-F]{1,4}$/.test(s)))throw new Error("Invalid IPv6 groups");
  const count=parts.flat().length;
  if((halves.length===1&&count!==8)||(halves.length===2&&count>=8))throw new Error("Invalid IPv6 length");
  const words=halves.length===1?parts[0]:[...parts[0],...Array(8-count).fill("0"),...parts[1]];
  if(words.slice(0,3).map(s=>parseInt(s,16)).join(",")!=="64890,4444,41440")throw new Error("IPv6 must be inside fd7a:115c:a1e0::/48");return v;
}
function sharingEndpoint(row){
  if(!row||typeof row.ipv4!=="string")throw new Error("Invalid Tailnet endpoint");
  const p=row.ipv4.split(".");if(p.length!==4||p.some(s=>! /^(0|[1-9][0-9]{0,2})$/.test(s)||Number(s)>255)||p[0]!=="100"||Number(p[1])<64||Number(p[1])>127)throw new Error("IPv4 must be inside 100.64.0.0/10");
  sharingInteger(row.port,1n);if(row.port>65535n)throw new Error("Port must be from 1 to 65535");
  if(typeof row.ts_fqdn!=="string"||!row.ts_fqdn.endsWith(".ts.net"))throw new Error("Enter the serving machine’s full Tailscale DNS name, such as cinema.tail123abc.ts.net, without a URL or port");
  const prefix=row.ts_fqdn.slice(0,-7),labels=prefix.split(".");
  if(labels.length===1&&/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(prefix))throw new Error("That is the tailnet DNS name. Add the serving machine’s name before it, such as cinema."+row.ts_fqdn+". Use the Machine name from Tailscale’s Machines page followed by the Tailnet DNS name from its DNS page.");
  if(prefix.length>240||labels.length<2||labels.some(s=>! /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(s)))throw new Error("Enter the serving machine’s full Tailscale DNS name in lowercase, such as cinema.tail123abc.ts.net, without a URL, port or trailing dot");
  if(typeof row.spki_sha256==="string"&&row.spki_sha256.startsWith("nodekey:"))throw new Error("That is a Tailscale node key. Copy the sharing certificate’s public-key pin from the serving Cinema’s Settings → Sharing page, under Before connecting Cinemas. Removing nodekey: does not make it a Cinema pin.");
  if(typeof row.spki_sha256!=="string"||! /^[0-9a-f]{64}$/.test(row.spki_sha256))throw new Error("Copy the sharing certificate’s 64-character lowercase public-key pin from the serving Cinema’s Settings → Sharing page, under Before connecting Cinemas");
  if(row.ipv6!=null)sharingIPv6(row.ipv6);
  return {ipv4:row.ipv4,ipv6:row.ipv6??null,ts_fqdn:row.ts_fqdn,port:row.port,spki_sha256:row.spki_sha256};
}
function sharingEndpoints(rows){if(!Array.isArray(rows)||rows.length<1)throw new Error("Enter at least one Tailnet endpoint");return rows.map(sharingEndpoint);}
function sharingImport(row){
  const r=row?.import;if(!r)throw new Error("Invalid import");
  for(const k of ["id","source_server_id","catalogue_epoch","claim_id"])sharingUUID(r[k]);
  if(r.remote_grant_id!=null)sharingUUID(r.remote_grant_id);
  if(!["claiming","pending","active","disabled","revoked"].includes(r.state)||(r.state==="active"&&!r.remote_grant_id))throw new Error("Invalid import state");
  for(const k of ["assignment_generation","lifecycle_generation","endpoint_generation"])sharingInteger(r[k]);
  if(r.observed_endpoint_revision!=null)sharingInteger(r.observed_endpoint_revision,0n);
  sharingEndpoints(r.endpoints);sharingCode(row.pairing_code);return row;
}
function sharingExport(row){
  const g=row?.grant;if(!g)throw new Error("Invalid export");
  for(const v of [g.id,g.recipient_server_id,row.invitation_id,row.claim_id])sharingUUID(v);
  for(const k of ["scope_generation","credential_generation","catalogue_generation","mutation_generation"])sharingInteger(g[k]);
  if(!["pending","active","disabled","revoked"].includes(g.state))throw new Error("Invalid export state");
  sharingIds(row.library_ids);sharingCode(row.pairing_code);return row;
}
function sharingRows(value,key,validate,max=32){const rows=value?.[key];if(!Array.isArray(rows)||rows.length>max)throw new Error("Invalid Sharing list");rows.forEach(validate);if(new Set(rows.map(r=>key==="imports"?r.import.id:r.grant.id)).size!==rows.length)throw new Error("Duplicate Sharing rows");return value;}
function sharingAssignments(groups){sharingIds(groups.map(g=>g.library_id));for(const g of groups){if(!Array.isArray(g.user_ids)||g.user_ids.length>256||new Set(g.user_ids).size!==g.user_ids.length)throw new Error("Invalid viewer assignments");g.user_ids.forEach(id=>sharingInteger(id,0n));}return groups;}
function sharingBoundSnapshot(snapshot,row){
  const r=row.import;
  if(snapshot?.import_id!==r.id||snapshot.server_id!==r.source_server_id||snapshot.catalogue_epoch!==r.catalogue_epoch||snapshot.lifecycle_generation!==r.lifecycle_generation||snapshot.expected_assignment_generation!==r.assignment_generation||snapshot.state!==r.state)throw new Error("Import changed. Reload before editing.");
  return snapshot;
}
function sharingMatrix(snapshot,scope,viewers,row){
  sharingBoundSnapshot(snapshot,row);sharingBoundSnapshot(scope,row);if(scope.state!=="active")throw new Error("Source must be active");
  if(!Array.isArray(scope.libraries))throw new Error("Source scope unavailable");sharingIds(scope.libraries.map(l=>l.library_id));
  scope.libraries.forEach(l=>{if(typeof l.name!=="string"||new TextEncoder().encode(l.name).length>256||!["movies","shows"].includes(l.kind)||typeof l.anime!=="boolean")throw new Error("Invalid Source library");});
  sharingAssignments(snapshot.assignments);sharingLocalRows(viewers,"username");
  const groups=snapshot.assignments.map(g=>({library_id:g.library_id,user_ids:[...g.user_ids]}));
  const libraries=scope.libraries.map(l=>({...l,outside:false})),ids=new Set(libraries.map(l=>l.library_id));
  for(const g of groups)if(!ids.has(g.library_id))libraries.push({library_id:g.library_id,name:"Outside current Source scope · "+g.library_id,outside:true});
  const users=viewers.map(v=>({...v})),known=new Set(users.map(v=>v.id));
  for(const id of new Set(groups.flatMap(g=>g.user_ids)))if(!known.has(id))users.push({id,username:"Unavailable viewer · "+id,is_admin:false});
  return {snapshot,groups,libraries,viewers:users};
}
function sharingLocalRows(rows,label){if(!Array.isArray(rows)||rows.length>4096||new Set(rows.map(r=>r.id)).size!==rows.length)throw new Error("Invalid local management list");rows.forEach(r=>{sharingInteger(r.id,0n);if(typeof r[label]!=="string")throw new Error("Invalid local label");});return rows;}
let SHARING_MANAGEMENT=null,SHARING_AUTH_EPOCH=0,SHARING_RENAME=null;
function sharingCapture(){if(API!=="/api/v1"||!/^https?:$/.test(new URL(location.origin).protocol))throw new Error("Invalid B management origin");return {epoch:SHARING_AUTH_EPOCH,auth:AUTH_GENERATION,token:TOKEN,origin:API,bOrigin:location.origin,route:location.hash,page:PAGE_RENDER_GENERATION};}
function sharingCurrent(c){return !!TOKEN&&c.epoch===SHARING_AUTH_EPOCH&&(!c.signal||!c.signal.aborted)&&(!c.observationState||(SHARING_MANAGEMENT===c.observationState&&(c.observationState.observationGeneration??0)===c.observationGeneration))&&(!c.work||(SHARING_MANAGEMENT===c.state&&c.state.revision===c.stateRevision&&c.state.editor===c.editor&&(!c.editor||c.editor.revision===c.editRevision)))&&c.auth===AUTH_GENERATION&&c.token===TOKEN&&c.origin===API&&c.bOrigin===location.origin&&c.route===location.hash&&c.page===PAGE_RENDER_GENERATION;}
function sharingRetire(reason=""){
  SHARING_RENAME?.cancel();
  sharingQRStop();
  SHARING_AUTH_EPOCH++;
  if(SHARING_MANAGEMENT?.connectionTimer!=null&&typeof clearTimeout==="function")clearTimeout(SHARING_MANAGEMENT.connectionTimer);
  if(SHARING_MANAGEMENT?.setupTimer!=null&&typeof clearTimeout==="function")clearTimeout(SHARING_MANAGEMENT.setupTimer);
  if(SHARING_MANAGEMENT?.refreshTimer!=null&&typeof clearTimeout==="function")clearTimeout(SHARING_MANAGEMENT.refreshTimer);
  if(SHARING_MANAGEMENT?.setupDeadlineTimer!=null&&typeof clearTimeout==="function")clearTimeout(SHARING_MANAGEMENT.setupDeadlineTimer);
  if(SHARING_MANAGEMENT?.freshnessTimer!=null&&typeof clearTimeout==="function")clearTimeout(SHARING_MANAGEMENT.freshnessTimer);
  if(SHARING_MANAGEMENT?.backgroundTimer!=null&&typeof clearTimeout==="function")clearTimeout(SHARING_MANAGEMENT.backgroundTimer);
  SHARING_MANAGEMENT?.setupController?.abort(new Error("Sharing page retired"));
  if(SHARING_MANAGEMENT?.networkReadDeadlineTimer!=null&&typeof clearTimeout==="function")clearTimeout(SHARING_MANAGEMENT.networkReadDeadlineTimer);
  SHARING_MANAGEMENT?.networkReadController?.abort(new Error("Sharing page retired"));
  if(SHARING_MANAGEMENT){const e=SHARING_MANAGEMENT.editor;if(e){e.text="";e.connection=null;e.waitingConnection=false;e.row=null;e.endpoints=[];e.matrix=null;e.selected=[];e.libraries=[];e.ready=false;}for(const r of [...SHARING_MANAGEMENT.imports,...SHARING_MANAGEMENT.exports])r.pairing_code="";if(SHARING_MANAGEMENT.invitation)sharingQRForget(SHARING_MANAGEMENT.invitation);SHARING_MANAGEMENT.alive=false;SHARING_MANAGEMENT.revision++;SHARING_MANAGEMENT.editor=null;SHARING_MANAGEMENT.invitation=null;SHARING_MANAGEMENT.imports=[];SHARING_MANAGEMENT.exports=[];SHARING_MANAGEMENT=null;}
  if(typeof SETTINGS_DATA!=="undefined"){delete SETTINGS_DATA.sharingImports;delete SETTINGS_DATA.sharingExports;delete SETTINGS_DATA.sharingStatus;delete SETTINGS_DATA.sharingInvitations;for(const k of ["sharingImports","sharingExports","sharingStatus","sharingInvitations"]){SETTINGS_LOADED.delete(k);if(typeof SETTINGS_LOADS!=="undefined")SETTINGS_LOADS.delete(k);}}
  if(typeof document!=="undefined"){const node=document.getElementById("sharing-management");if(node){node.replaceChildren();if(reason)node.textContent=reason;}}
}
function sharingRouteChanged(){if(!/^#\/settings\/sharing(?:\/|$)/.test(location.hash)||(SHARING_MANAGEMENT&&!sharingCurrent(SHARING_MANAGEMENT.capture)))sharingRetire();}
async function sharingBody(res,limit,capture){
  const length=res.headers?.get("content-length");if(length!=null&&(!/^[0-9]{1,9}$/.test(length)||BigInt(length)>BigInt(limit)))throw new Error("Sharing response exceeds its bound");
  const reader=res.body?.getReader();if(!reader)throw new Error("Sharing response stream unavailable");
  const chunks=[];let size=0;
  try{while(true){const {value,done}=await reader.read();if(!sharingCurrent(capture))throw new Error("Sharing authorization changed");if(done)break;size+=value.byteLength;if(size>limit)throw new Error("Sharing response exceeds its bound");chunks.push(value);}}
  catch(error){await reader.cancel().catch(()=>{});throw error;}
  const bytes=new Uint8Array(size);let offset=0;for(const chunk of chunks){bytes.set(chunk,offset);offset+=chunk.byteLength;}
  return sharingJSON(new TextDecoder("utf-8",{fatal:true}).decode(bytes));
}
async function sharingRequest(path,{method="GET",body=null,capture=sharingCapture()}={}){
  if(!sharingCurrent(capture))throw new Error("Sharing authorization changed");
  const parts=path.split("?");if(parts.length>2)throw new Error("Invalid management route");
  const segments=parts[0].split("/").slice(1);
  let allowed=["/libraries","/users","/sharing/status","/sharing/imports","/sharing/exports","/sharing/invitations","/sharing/endpoints","/sharing/network-authorization","/sharing/nodes","/sharing/connection","/sharing/own-node","/sharing/route","/sharing/route/retire"].includes(parts[0])||(parts[0]==="/system/logs"&&method==="GET");
  if(segments[0]==="sharing"&&["imports","exports","invitations"].includes(segments[1])&&segments.length>=3&&segments.length<=4){
    sharingUUID(segments[2]);allowed=segments.length===3||(segments[1]==="imports"&&["re-pair","rotate","assignments","libraries","endpoints","connection","name"].includes(segments[3]))||(segments[1]==="exports"&&["approve","libraries","name","device-links"].includes(segments[3]));
  }
  if(segments[0]==="sharing"&&segments[1]==="network-authorization"&&segments[2]==="stranded"&&segments.length===4&&method==="DELETE"){sharingUUID(segments[3]);allowed=true;}
  if((method==="GET"||method==="PUT")&&(parts[0]==="/sharing/limits"||
      (segments.length===4&&["imports","exports"].includes(segments[1])&&segments[0]==="sharing"&&segments[3]==="limits")))allowed=true;
  if(!allowed)throw new Error("Invalid management route");
  if(parts[0]==="/system/logs"&&(parts.length!==2||!/^scope=sharing&level=(?:info|warn)&limit=[1-9][0-9]{0,2}$/.test(parts[1])))throw new Error("Invalid management route");
  if(parts.length===2&&parts[0]!=="/system/logs"){if(parts[0]!=="/sharing/exports"||!/^after=[0-9a-f-]+$/.test(parts[1]))throw new Error("Invalid management cursor");sharingUUID(parts[1].slice(6));}

  const headers={authorization:"Bearer "+capture.token},floor=readAfterRequest();if(floor.index)headers["x-plurx-read-after"]=floor.index;
  const serialized=body===null?null:sharingJSONString(body);if(serialized!==null){if(new TextEncoder().encode(serialized).length>131072)throw new Error("Sharing update exceeds 128 KiB. No request sent.");headers["content-type"]="application/json";}
  if(method!=="GET"&&capture.work&&capture.editor)capture.editor.sent=true;
  if(method!=="GET"&&SHARING_MANAGEMENT)sharingInvalidateObservations(SHARING_MANAGEMENT);
  let res;try{res=await fetch(capture.origin+path,{method,headers,body:serialized,redirect:"error",...(capture.signal?{signal:capture.signal}:{})});}catch(error){if(method!=="GET")forgetReadAfter(floor);throw error;}
  if(!sharingCurrent(capture)){if(res.body)await res.body.cancel().catch(()=>{});throw new Error("Sharing authorization changed");}
  const expected=new URL(capture.origin+path,capture.bOrigin).href;if(res.redirected||(res.url&&res.url!==expected))throw new Error("Sharing response changed B origin");
  const index=res.headers?.get("x-plurx-commit-index")??null;if(index==null&&method!=="GET")forgetReadAfter(floor);else observeReadAfter(index,floor);
  if(res.status===401||res.status===403){sharingRetire("Sharing authorization refused. Leave and reopen Sharing after restoring access.");if(res.status===401)clearLocalSession(capture.auth,"Your session ended on the server.");const error=new Error("Sharing authorization refused");Object.assign(error,{status:res.status});throw error;}
  const limit=path==="/libraries"||path==="/users"||path==="/sharing/imports"||path==="/sharing/network-authorization"||path.endsWith("/assignments")||path.startsWith("/system/logs?")?4194304:131072;
  // A removal may answer with no content, and a server that predates a route
  // answers 404 with a body that is not Sharing JSON: keep the status.
  if(res.status===204)return null;
  let data;try{data=await sharingBody(res,limit,capture);}catch(error){if(!res.ok&&sharingCurrent(capture))Object.assign(error,{status:res.status});throw error;}
  if(!sharingCurrent(capture))throw new Error("Sharing authorization changed");
  if(!res.ok){const diagnosis=sharingDiagnosis(data?.diagnosis);const message=data?.code==="sharing_network_holder_unreachable"?sharingKeeperUnreachable():data?.code==="sharing_handoff_rate_limited"?SHARING_RATE_LIMITED:data?.code==="learner_route_ineligible"?"This server is a non-voting read worker, so it can’t change sharing. Open a voting server to do this.":diagnosis?[diagnosis.summary,diagnosis.next_step].filter(Boolean).join(" "):data?.code==="sharing_peer_unavailable"?"Could not verify the source Cinema’s private connection. Check both Cinemas’ Sharing setup status. If the source addresses or certificate changed, create a fresh invitation.":typeof data?.message==="string"?data.message:typeof data?.error==="string"?data.error:"Sharing request refused. Reload before trying again.";const error=new Error(message);Object.assign(error,{status:res.status,code:data?.code,diagnosis});throw error;}
  return data;
}
async function sharingManagementRead(path,capture=sharingCapture()){
  if(path==="/sharing/exports")return sharingReadExports(capture);
  const value=await sharingRequest(path,{capture});
  if(path==="/sharing/status"){
    const [addresses,authorization]=await Promise.allSettled([sharingReadManifest(capture),sharingReadNetworkAuthorization(capture,value.node_id)]);
    if(!sharingCurrent(capture))throw new Error("Sharing authorization changed");
    return {...value,...(addresses.status==="fulfilled"?{address_manifest:addresses.value}:{address_manifest_error:addresses.reason.message}),...(authorization.status==="fulfilled"?{network_authorization:authorization.value}:{network_authorization:null,network_authorization_error:authorization.reason.message})};
  }
  return path==="/sharing/imports"?sharingRows(value,"imports",sharingImport):path==="/sharing/invitations"?sharingInvitations(value):value;
}
async function sharingReadNetworkAuthorization(capture,expectedNodeId){
  const value=await sharingRequest("/sharing/network-authorization",{capture});
  if(typeof value?.configured!=="boolean")throw new Error("Saved Tailscale authorization could not be read");
  if(typeof expectedNodeId!=="string"||!expectedNodeId||typeof value.node_id!=="string"||value.node_id!==expectedNodeId)throw new Error("Tailscale account status came from a different or unidentified node. Refresh connections before changing authorization.");
  return value;
}
async function sharingReadNetworkAuthorizationBounded(capture,expectedNodeId){
  const s=SHARING_MANAGEMENT;if(!s||!sharingCurrent(capture))throw new Error("Sharing authorization changed");
  const controller=new AbortController();s.networkReadController=controller;
  let aborted;
  const stopped=new Promise((_,reject)=>{aborted=()=>reject(controller.signal.reason||new Error("Saved authorization check cancelled"));controller.signal.addEventListener("abort",aborted,{once:true});});
  const deadline=setTimeout(()=>controller.abort(new Error("Saved authorization check timed out")),10000);s.networkReadDeadlineTimer=deadline;
  try{return await Promise.race([sharingReadNetworkAuthorization({...capture,signal:controller.signal},expectedNodeId),stopped]);}
  finally{
    clearTimeout(deadline);controller.signal.removeEventListener("abort",aborted);controller.abort();
    if(s.networkReadDeadlineTimer===deadline)s.networkReadDeadlineTimer=null;if(s.networkReadController===controller)s.networkReadController=null;
  }
}
// History shares the API's UUID-ordered pages with current requests. Read the
// bounded complete list so old revoked grants cannot hide a pending recipient.
async function sharingReadExports(capture){
  const exports=[],ids=new Set(),cursors=new Set();let next=null,ended=[];
  for(let page=0;page<128;page++){
    const value=sharingRows(await sharingRequest("/sharing/exports"+(next?"?after="+sharingUUID(next):""),{capture}),"exports",sharingExport);
    if(page===0){ended=Array.isArray(value.ended)?value.ended:[];if(ended.length>32)throw new Error("Invalid ended shares");ended.forEach(sharingExport);}
    for(const row of value.exports){if(ids.has(row.grant.id))throw new Error("Repeated export page");ids.add(row.grant.id);exports.push(row);}
    if(exports.length>4096)throw new Error("Connection list exceeds its bound");
    if(value.next==null)return {exports,next:null,ended};
    sharingUUID(value.next);if(cursors.has(value.next))throw new Error("Export cursor did not advance");cursors.add(value.next);next=value.next;
  }
  throw new Error("Connection list exceeds its page bound");
}
// Transient form state is page/account scoped; a successful mutation is
// followed by a fresh read before another edit. No request is automatically
// replayed.
function sharingManagementPanel(data){
  const settings=data.settings||{},enabled=!!settings.sharing_enabled;
  sharingRows(data.sharingImports,"imports",sharingImport);sharingRows(data.sharingExports,"exports",sharingExport,4096);sharingInvitations(data.sharingInvitations);
  if(!SHARING_MANAGEMENT||!sharingCurrent(SHARING_MANAGEMENT.capture))SHARING_MANAGEMENT={capture:sharingCapture(),alive:true,revision:0,editor:null,invitation:null,imports:data.sharingImports.imports,exports:data.sharingExports.exports,next:data.sharingExports.next??null,ended:sharingEndedNotices(data.sharingImports,data.sharingExports),invitations:data.sharingInvitations.invitations,error:"",busy:false,confirm:null,details:Object.create(null),approveText:Object.create(null)};
  const s=SHARING_MANAGEMENT;
  s.status=data.sharingStatus;s.hardwareEncoder=data.sys?.transcoding_facts?.find(f=>f.id==="hardware_encoding")?.enabled;s.enabled=enabled;s.readiness=data.developerReadiness;
  if(enabled){sharingScheduleSetup();sharingScheduleRefresh();sharingAutoCheck();sharingScheduleBackground(!s.log);}
  return setHead("Sharing","Share your libraries with another Cinema, and watch libraries shared with you.","")+`<div id="sharing-management">${sharingManagementHTML()}</div>`;
}
function sharingInvitations(value){
  const rows=value?.invitations;if(!Array.isArray(rows)||rows.length>32)throw new Error("Invalid invitation list");
  for(const r of rows){sharingUUID(r.id);sharingIds(r.library_ids);sharingInteger(r.created_at_ms,0n);sharingInteger(r.expires_at_ms,0n);}
  if(new Set(rows.map(r=>r.id)).size!==rows.length)throw new Error("Duplicate invitations");return value;
}
// Ended shares are never rows: one the other Cinema ended is a notice the
// owner dismisses (DELETE), after which no list returns it.
function sharingEndedNotices(imports,exports){
  const text=v=>typeof v==="string"&&v.length<=128?v:"";
  const ended=[];
  for(const r of Array.isArray(imports?.ended)?imports.ended.slice(0,32):[]){sharingUUID(r.id);ended.push({kind:"import",id:r.id,name:text(r.source_name)||"A Cinema"});}
  for(const r of Array.isArray(exports?.ended)?exports.ended.slice(0,32):[]){sharingExport(r);ended.push({kind:"export",id:r.grant.id,name:text(r.recipient_name)||"A Cinema"});}
  return ended;
}
function sharingButton(label,action,disabled=false,cls="ghost sm"){return `<button type="button" class="${cls}" onclick="${action}"${disabled?" disabled":""}>${esc(label)}</button>`;}
function sharingInput(label,key,value,kind="text"){
  const e=SHARING_MANAGEMENT.editor;return `<label>${esc(label)}<input type="${kind}" value="${esc(value||"")}" autocomplete="off" autocapitalize="none" spellcheck="false" oninput="sharingEdit('${key}',this.value)"${e.busy?" disabled":""}></label>`;
}
function sharingCardHead(title,sub="",tools=""){return `<div class="cardhead"><div><h2 class="section">${esc(title)}</h2>${sub?`<p class="sub">${esc(sub)}</p>`:""}</div>${tools?`<div class="cardtools">${tools}</div>`:""}</div>`;}
function sharingCard(body,id="",cls=""){return `<div class="card setcard${cls?" "+cls:""}"${id?` id="${id}"`:""}>${body}</div>`;}
function sharingMarkHTML(name,id){
  const initials=String(name||"?").trim().split(/\s+/).filter(p=>/^[\p{L}\p{N}]/u.test(p)).slice(0,2).map(p=>Array.from(p)[0]||"").join("").toLocaleUpperCase()||"?";
  return `<span class="shared-source-mark shared-tone-${parseInt(String(id).slice(0,8),16)%6||0}" aria-hidden="true">${esc(initials)}</span>`;
}
function sharingPill(text,kind=""){return `<span class="pill${kind?" "+kind:""}">${esc(text)}</span>`;}
function sharingRowHTML(mark,title,pill,sub,actions,extra="",cls=""){
  return `<div class="sx-row${cls?" "+cls:""}">${mark}<div class="sx-row-body"><h4>${esc(title)} ${pill}</h4>${sub?`<p>${sub}</p>`:""}${extra}</div>${actions?`<div class="sx-row-actions">${actions}</div>`:""}</div>`;
}
function sharingAgo(ms){
  const n=Number(ms);if(!Number.isFinite(n)||n<=0)return "";
  const s=Math.round((Date.now()-n)/1000);
  if(s<60)return s<=1?"just now":s+" seconds ago";if(s<3600){const m=Math.round(s/60);return m===1?"a minute ago":m+" minutes ago";}
  const d=new Date(n),today=new Date();return d.toDateString()===today.toDateString()?"today at "+sharingClock(n):d.toLocaleDateString([], {month:"short",day:"numeric"})+" at "+sharingClock(n);
}
function sharingClock(ms){try{return new Date(Number(ms)).toLocaleTimeString([], {hour:"numeric",minute:"2-digit"});}catch{return "";}}
function sharingUntil(ms){const days=Math.ceil((Number(ms)-Date.now())/86400000);return days<=0?"expires today":days===1?"expires tomorrow":"expires in "+days+" days";}
function sharingList(names){return names.length<=1?names.join(""):names.slice(0,-1).join(", ")+" and "+names[names.length-1];}
function sharingCode4(code){return String(code||"").replace(/(.{4})(?=.)/g,"$1 ");}
// Sharing on or off is the saved setting. Readiness is advice only: the
// switch saves either choice whatever the setup state.
function sharingSwitchHTML(s){
  const on=!!s.enabled,kept=s.imports.length+s.exports.length;
  const text=on?"Turn off to pause all sharing in both directions. Your shares and invitations are kept.":kept?`Sharing is paused. Nobody can reach your libraries and libraries shared with you are hidden. Your ${s.exports.length} ${s.exports.length===1?"share":"shares"} and ${s.imports.length} shared ${s.imports.length===1?"library":"libraries"} are kept and come back when you turn this on.`:"Turn on to share libraries with another Cinema, or to watch libraries someone shares with you. Cinema sets up its private Tailscale connection for you; no router changes are needed.";
  return sharingCard(`<div class="sx-master"><div><h2 id="sharing-switch-label">Shared libraries</h2><p>${esc(text)}</p>${s.switchError?`<p role="alert" class="sx-alert">${esc(s.switchError)}</p>`:""}</div><button type="button" class="sx-switch${on?" on":""}" role="switch" aria-checked="${on}" aria-labelledby="sharing-switch-label" onclick="sharingToggle(${!on})"${s.switchBusy?" disabled":""}><span>${s.switchBusy?"Saving…":on?"On":"Off"}</span><i></i></button></div>`,"cinema-sharing-settings","sx-mastercard");
}
async function sharingToggle(enabled){
  const s=SHARING_MANAGEMENT;if(!s||s.switchBusy||!sharingCurrent(s.capture))return;
  const capture={...s.capture};s.switchBusy=true;s.switchError="";sharingPaint();
  try{
    const saved=cacheSettings(await api("/settings",{method:"PUT",body:{sharing_enabled:!!enabled}}));
    if(SHARING_MANAGEMENT!==s||!sharingCurrent(capture))return;
    s.switchBusy=false;if(!!saved.sharing_enabled!==!!enabled)throw new Error("The setting was not confirmed. Try again.");
    // The page reloads itself after a save.
    sharingRetire();void render();
  }catch(error){if(SHARING_MANAGEMENT===s&&sharingCurrent(capture)){s.switchBusy=false;s.switchError=error.message;sharingPaint();}}
}
// The account and tailnet this Cinema's host is signed in to, if observed.
function sharingIdentity(status){
  const t=status?.host_setup?.tailscale;if(!t||typeof t!=="object")return null;
  const text=v=>typeof v==="string"&&v.length<=256?v:null;
  return {login:text(t.login_name),tailnet:text(t.tailnet),dns:text(t.dns_name),ipv4:text(t.ipv4)};
}
function sharingCheckHTML(kind,label,text,detail=""){
  const mark=kind==="ok"?"✓":kind==="bad"?"✗":"…";
  return `<li class="sharing-check sharing-check-${kind}"><span class="sharing-check-mark" aria-hidden="true">${mark}</span><span class="sharing-check-text"><strong>${esc(label)}:</strong> ${esc(text)}${detail}</span></li>`;
}
function sharingClustered(){return typeof SERVER!=="undefined"&&!!SERVER?.cluster_enabled;}
// A server the cluster has no hostname for can be listed under its id. Use a roster another page has
// already read, never a new request; the app shows an unnamed node by its id.
function sharingRosterName(id){
  const roster=typeof SETTINGS_DATA!=="undefined"?SETTINGS_DATA.cluster?.nodes:null;
  const activity=typeof ACTIVITY_DATA!=="undefined"?ACTIVITY_DATA.detail?.node_hostnames||ACTIVITY_DATA.overview?.node_hostnames:null;
  const name=(Array.isArray(roster)?roster.find(r=>r?.node_id===id)?.hostname:null)||activity?.[id];
  return typeof name==="string"?name:"";
}
function sharingNodeName(nodes,id){
  const n=(nodes||[]).find(r=>r.node_id===id),own=typeof n?.name==="string"&&n.name!==id?n.name:"";
  return own||sharingRosterName(id)||(n?id:"");
}
const SHARING_RATE_LIMITED="Wait a couple of seconds and try again.";
// The key exists but its server did not answer: never an invitation to link one.
function sharingKeeperUnreachable(kept=""){
  const s=SHARING_MANAGEMENT,id=s?.status?.network_authorization?.holder_node_id,name=typeof id==="string"?sharingNodeName(s.nodes,id):"";
  return (name?name+", the server that keeps the key,":"The server that keeps the key")+" can’t be reached"+(kept?", so "+kept:"")+". Try again when it is back.";
}
const SHARING_KEEPER_LEFT="The server that kept the key has left the cluster. Cinema clears this by itself within about ten minutes; then the account key can be linked again on any server.";
// In a cluster there is one account link, and every server answers for it with
// the same facts, so this row reads the same wherever the page is opened.
function sharingAccountCheck(status,busy,cluster=null){
  const label="Invites to other Tailscale accounts",a=status?.network_authorization,known=typeof a?.configured==="boolean";
  const link=t=>` <button type="button" class="linkbtn" onclick="sharingOpen('network')"${busy?" disabled":""}>${esc(t)}</button>`;
  if(!known)return {kind:"wait",html:sharingCheckHTML("wait",label,"Could not be checked right now"+(status?.network_authorization_error?" ("+status.network_authorization_error+")":""))};
  if(cluster&&a.holder_in_cluster===false)return {kind:"bad",html:sharingCheckHTML("bad",label,SHARING_KEEPER_LEFT)};
  const keeper=cluster&&typeof a.holder_node_id==="string"?sharingNodeName(cluster.nodes,a.holder_node_id)||"one server in this cluster":"";
  if(keeper&&a.configured&&a.holder_reachable===false){const name=sharingNodeName(cluster.nodes,a.holder_node_id)||"One server in this cluster";return {kind:"bad",html:sharingCheckHTML("bad",label,name+", the server that keeps the key, can't be reached. Invitations to other Tailscale accounts wait until it is back. Existing shares keep working.",link("Update key"))};}
  const problem=a.observation_error==="sharing_network_rate_limited"?"Tailscale is limiting this account's requests for now; Cinema checks again shortly.":a.observation_error==="sharing_network_authorization_required"?"Tailscale refused the saved API key. It may have expired.":a.observation_error?"The Tailscale account check failed ("+String(a.observation_error).replaceAll("_"," ")+").":"";
  if(!a.configured&&!problem)return {kind:"wait",html:sharingCheckHTML("wait",label,"Not set up. Only needed when the other person has their own Tailscale account.",link("Link account"))};
  const kept=keeper?" · the key is kept on "+keeper:"";
  return problem?{kind:"bad",html:sharingCheckHTML("bad",label,problem,link(a.configured?"Update key":"Link account"))}:{kind:"ok",html:sharingCheckHTML("ok",label,"Ready · your Tailscale account is linked"+(typeof a.tailnet==="string"?" ("+a.tailnet+")":"")+kept,link("Update key"))};
}
// Ended shares Tailscale still has. Never a reason not to invite someone, so
// it has its own row, and none when the account row already names the cause.
function sharingCleanupCheck(status,busy){
  const a=status?.network_authorization,code=typeof a?.last_error==="string"?a.last_error:"";
  if(!code||a.observation_error||a.holder_in_cluster===false||(a.configured&&a.holder_reachable===false))return null;
  const link=t=>` <button type="button" class="linkbtn" onclick="sharingOpen('network')"${busy?" disabled":""}>${esc(t)}</button>`;
  const row=(text,detail="")=>({kind:"bad",html:sharingCheckHTML("bad","Removing ended shares",text,detail)});
  if(code==="sharing_network_authorization_required"&&(!a.configured||a.last_error_status==null||String(a.last_error_status)==="401"))return a.configured?row("Tailscale refused the saved API key, so ended shares stay listed there.",link("Update key")):row("Some shares have ended here but are still listed in Tailscale. Cinema needs a Tailscale API key to remove them.",link("Link account"));
  if(code==="sharing_network_rate_limited")return row("Tailscale is limiting this account's requests for now. Cinema tries again by itself.");
  const said=typeof a.last_error_message==="string"?a.last_error_message.replace(/[.\s]+$/,""):"",http=a.last_error_status!=null?"HTTP "+String(a.last_error_status):"";
  if(!said&&!http)return row("Cinema could not finish removing ended shares from Tailscale ("+code.replaceAll("_"," ")+"). New invitations are not affected. Cinema tries again every 30 seconds.");
  return row("Cinema could not finish removing ended shares. Tailscale answered"+(said?": “"+said+"”"+(http?" ("+http+")":""):" "+http)+". New invitations are not affected. Cinema tries again every 30 seconds.");
}
// Records of shares made under an account this Cinema can no longer act for.
// Only an admin can drop them.
function sharingStrandedHTML(s){
  const all=s.status?.network_authorization?.stranded;
  const rows=(Array.isArray(all)?all:[]).filter(r=>r&&sharedCatalogueUuid(r.invitation_id)).slice(0,64).map(r=>{
    const id=r.invitation_id,made=new Date(Number(r.created_at_ms));
    const devices=(Array.isArray(r.devices)?r.devices:[]).map(d=>typeof d==="string"?d:typeof d?.name==="string"&&d.name?d.name:typeof d?.id==="string"?d.id:"").filter(Boolean);
    const sub=esc([Number(r.created_at_ms)>0&&!Number.isNaN(made.getTime())?"Created "+made.toLocaleDateString([], {month:"short",day:"numeric",year:"numeric"}):"",typeof r.tailnet==="string"&&r.tailnet?"made under the Tailscale account "+r.tailnet:"",devices.join(", ")].filter(Boolean).join(" · "));
    const [title,why]=r.reason==="unknown_outcome"?["Unfinished Tailscale share record","Cinema asked Tailscale to share a device and never learned whether it happened, so the share may or may not exist. In the Tailscale admin console, check the sharing of "+(devices.join(", ")||"this server's device")+", then discard this record."]
      :r.reason==="unreadable"?["Unreadable Tailscale share record","Cinema can't read this stored record. Discarding it is safe for Cinema, but check by hand in the Tailscale admin console for any share it tracked."]
      :["Old Tailscale share record","This Cinema cannot remove it with the linked account."];
    const mark='<span class="shared-source-mark sx-mark-plain" aria-hidden="true">!</span>';
    if(sharingConfirming("stranded",id))return sharingRowHTML(mark,title,"",sub,"",sharingConfirmHTML("<strong>Discard this record?</strong> Cinema stops tracking it. This does not remove any share from Tailscale; check the Tailscale admin console.","Discard record",`sharingDiscardStranded('${id}')`),"sx-deleting");
    return sharingRowHTML(mark,title,sharingPill("Needs attention","warn"),sub,sharingButton("Discard record",`sharingConfirm('stranded','${id}')`,s.busy,"danger sm"),`<p>${esc(why)}</p>`);
  });
  return rows.length?`<div class="sx-list">${rows.join("")}</div>`:"";
}
const SHARING_DISCARD_REFUSED=Object.freeze({sharing_not_found:"That record is already gone.",sharing_network_not_stranded:"Cinema can act on this record again, so it was kept.",sharing_network_authorization_required:"The account key is missing or no longer works, so the record was kept. Update the key, then try again.",sharing_handoff_rate_limited:SHARING_RATE_LIMITED});
async function sharingDiscardStranded(id){
  await sharingWork(async(s)=>{
    const c=s.requestCapture,reread=async()=>{s.status=await sharingManagementRead("/sharing/status",c);};
    try{await sharingRequest("/sharing/network-authorization/stranded/"+sharingUUID(id),{method:"DELETE",capture:c});}
    catch(error){
      const plain=error.code==="sharing_network_holder_unreachable"?sharingKeeperUnreachable("the record was kept"):SHARING_DISCARD_REFUSED[error.code];if(!plain)throw error;
      s.confirm=null;try{await reread();}catch(_){/* The next refresh shows it. */}
      throw new Error(plain);
    }
    s.confirm=null;s.error="";s.flash="Record discarded.";
    try{await reread();}catch(_){s.flash+=" The status refreshes by itself shortly.";}
  });
}
// Every server's own Tailscale device. Read at most every 30 seconds, off the
// page's existing repaints; a server without the route keeps the old card.
async function sharingLoadNodes(){
  const s=SHARING_MANAGEMENT;if(!s||!s.enabled||!sharingClustered()||s.nodesBusy||s.nodesUnsupported||!sharingCurrent(s.capture))return;
  if(s.nodesAt&&Date.now()-s.nodesAt<30000)return;
  const capture={...s.capture};s.nodesBusy=true;s.nodesAt=Date.now();
  try{
    const value=await sharingRequest("/sharing/nodes",{capture});
    if(!Array.isArray(value?.nodes))throw new Error("Invalid server list");
    s.nodes=value.nodes.filter(n=>n&&typeof n.node_id==="string").slice(0,64);s.nodesError=false;
  }catch(error){s.nodes=null;s.nodesError=true;if(error.status===404)s.nodesUnsupported=true;}
  finally{s.nodesBusy=false;}
  if(SHARING_MANAGEMENT===s&&sharingCurrent(capture))sharingPaintObservation();
}
// The newest invitation's share of one server's device, if it has one.
function sharingNodeShare(status,dns){
  const all=status?.network_authorization?.shares;if(!dns||!Array.isArray(all))return "";
  const name=v=>String(v).toLowerCase().replace(/\.$/,"");
  const latest=all.filter(r=>r&&Array.isArray(r.shares)).reduce((a,b)=>!a||Number(b.created_at_ms)>Number(a.created_at_ms)?b:a,null);
  const share=latest?.shares.find(x=>x&&typeof x.device==="string"&&name(x.device)===name(dns));
  return !share?"":share.accepted===true?"Latest invitation: share accepted":share.accepted===false?"Latest invitation: share not accepted yet":"Latest invitation: share could not be checked";
}
const SHARING_NODE_SETUP=Object.freeze({ready:"Ready for other Cinemas to reach",pending:"Still setting up",disabled:"Sharing is off on this server",tailscale_missing:"Tailscale isn't installed",sign_in_required:"Tailscale needs sign-in",node_sign_in_required:"Cinema's Tailscale device needs sign-in",permission_required:"Cinema isn't allowed to configure Tailscale",port_conflict:"Other Cinemas can't reach it: port 32443 is in use",native_setup_required:"Private forwarding isn't set up",tailnet_locked:"Waiting for a Tailnet Lock signature",unavailable:"Tailscale setup could not be checked"});
function sharingNodeRowHTML(s,n){
  const name=sharingNodeName([n],n.node_id)||"Unnamed server",self=n.is_self===true?sharingPill("This page","acc"):"";
  const keeps=n.holds_key===true?sharingPill("Keeps the account key"):"",mark=sharingMarkHTML(name,n.node_id);
  if(n.reachable===false)return sharingRowHTML(mark,name,[self,sharingPill("Could not be reached","warn"),keeps].join(" "),"This server could not be reached, so its Tailscale details are unknown.","");
  const t=n.tailscale&&typeof n.tailscale==="object"?n.tailscale:null,dns=typeof t?.dns_name==="string"?t.dns_name:"",ipv4=typeof t?.ipv4==="string"?t.ipv4:"";
  const online=n.tailscale_online===true?sharingPill("Online","ok"):n.tailscale_online===false?sharingPill("Offline","bad"):sharingPill("Unknown");
  const state=typeof n.setup_state==="string"?n.setup_state:"";
  const reach=state==="ready"&&n.tailscale_online===false?"Other Cinemas can't reach it while Tailscale is offline":SHARING_NODE_SETUP[state]||(state?"Not ready ("+state.replaceAll("_"," ")+")":"Not known whether other Cinemas can reach it");
  const device=dns?dns+(ipv4?" ("+ipv4+")":""):"No Tailscale device reported";
  const message=state!=="ready"&&typeof n.message==="string"&&n.message?`<p>${esc(n.message)}</p>`:"";
  return sharingRowHTML(mark,name,[self,online,keeps].join(" "),esc([device,reach,sharingNodeShare(s.status,dns)].filter(Boolean).join(" · ")),"",message);
}
function sharingReadyNodes(s){return sharingClustered()&&!s.nodesUnsupported?(s.nodes||[]).filter(n=>n.reachable!==false&&n.setup_state==="ready"&&n.tailscale_online===true):[];}
function sharingNodesHTML(s){
  if(!s.nodes)return `<p class="hint" role="status">${s.nodesError?"The list of servers could not be read right now.":"Checking the servers in this cluster…"}</p>`;
  return `<div class="sx-list">${s.nodes.map(n=>sharingNodeRowHTML(s,n)).join("")}</div>`;
}
// One headline from the fields /sharing/status already returns, then the
// problem and the steps to fix it for each state that is not ready.
// During a switch the computer's Tailscale still carries sharing, so the new
// device's sign-in steps are shown without blocking anything.
function sharingTailscaleModel(status,busy=false,cluster=null){
  const m=sharingConnectionModel(status,busy,cluster),setup=status?.host_setup;
  if(setup?.switching!==true||m.kind==="ok"||setup.state==="disabled")return m;
  return {...m,kind:"wait",mark:"…",title:"Moving to Cinema's own Tailscale device.",lead:"Sharing keeps using this computer's Tailscale until the new device is ready. "+m.lead,blocked:false};
}
function sharingConnectionModel(status,busy,cluster){
  const setup=status?.host_setup,phase=setup?.state,checked=setup?.checked_at_ms,age=checked==null?null:Date.now()-Number(checked);
  const own=setup?.own_node===true,id=sharingIdentity(status),host=id?.dns?id.dns.split(".")[0]:own?"Cinema's Tailscale device":"this computer",who=id?.login||id?.tailnet||"";
  const server=id?.dns?`<strong>${esc(id.dns)}</strong>${id.ipv4?" ("+esc(id.ipv4)+")":""}`:"";
  const signed=who?`Signed in as <strong>${esc(who)}</strong>`:"";
  const message=typeof setup?.message==="string"?setup.message:"",detail=typeof setup?.detail==="string"?setup.detail:"";
  const foot=checked!=null?"Checked "+sharingAgo(checked):"";
  const stale=!!status?.observation_error||(age!=null&&(!Number.isFinite(age)||age>30000||age< -30000));
  // In a cluster the account row is drawn under "This cluster", not among
  // this server's checks; its problems still reach the headline.
  const account=sharingAccountCheck(status,busy,cluster),cleanup=sharingCleanupCheck(status,busy),accountCheck=cluster?[]:[account.html,...(cleanup?[cleanup.html]:[])];
  const tailscale=ok=>sharingCheckHTML(ok?"ok":"bad","Tailscale",ok?(own?"Cinema's own Tailscale device is running and signed in":"Running and signed in on this computer"):"Not connected");
  // Cinema in a container joins Tailscale as its own device; these lines
  // only appear for that device.
  const keyed=status?.network_authorization?.configured===true;
  const expiry=own&&typeof setup?.key_expiry==="string"?sharingCheckHTML("wait","Device key","Expires "+setup.key_expiry+". "+(keyed?"Cinema turns expiry off with the saved API key and retries hourly; if this date stays, check that the key can manage devices.":(cluster?"No account key is linked,":"This server has no saved API key,")+" so an admin must use the sign-in link again then; sharing through this server stops until they do.")):"";
  const legacy=own&&setup?.legacy_host_component===true?sharingCheckHTML("bad","Old host helper","A sharing helper from an earlier Cinema is still set up on the Docker host and is no longer used. On the Docker host, in the Cinema folder, run"," <code>python3 scripts/uninstall-sharing-host</code>"):"";
  const extra=[expiry,legacy].filter(Boolean);
  const manifest=status&&Object.hasOwn(status,"address_manifest")?status.address_manifest:undefined;
  const listening=!status?.listener||status.listener==="listening";
  if(stale)return {kind:"warn",mark:"?",title:"Can't tell right now. The last check didn't finish.",lead:(checked!=null?"The last successful check was "+esc(sharingAgo(checked))+". ":"")+"Sharing may still be working.",foot:checked!=null?"Last successful check "+sharingAgo(checked):"",blocked:false};
  if(own&&phase==="disabled")return {kind:"wait",mark:"…",title:"Sharing is off. Cinema's Tailscale device is offline.",lead:"It comes back as the same device when you turn sharing on. To take it off your tailnet for good, remove it: Cinema forgets its sign-in"+(status?.network_authorization?.configured===true?" and deletes it with the saved API key.":". With no saved API key, also remove it in the Tailscale admin console."),steps:[sharingButton("Remove Cinema's Tailscale device","sharingRemoveOwnNode()",busy)],checks:extra.length?extra:undefined,foot,blocked:true};
  if(!phase||phase==="pending"||phase==="disabled")return {kind:"wait",mark:"…",title:"Checking Tailscale…",lead:(own?"Cinema is starting its own Tailscale device. ":"Cinema is setting up its private connection. ")+"This usually takes a few seconds."+(detail?" <span class=\"muted\">"+esc(detail)+"</span>":""),foot,blocked:true};
  const steps=(lead,list,title="Not connected.")=>({kind:"bad",mark:"✗",title,lead,steps:list,foot,blocked:true});
  if(phase==="tailscale_missing")return steps("Shared libraries travel over Tailscale, a private network between your computers. Cinema can't share without it.",[`Install Tailscale on <strong>${esc(host)}</strong> from <a href="https://tailscale.com/download" target="_blank" rel="noopener noreferrer">tailscale.com/download</a>.`,"Sign in to your Tailscale account.","Come back here and choose Check again."],"Not connected. Tailscale isn't installed on this computer.");
  if(phase==="sign_in_required")return steps("Nobody can reach your shared libraries and libraries shared with you are unavailable. Nothing is deleted.",[`Open the Tailscale app on <strong>${esc(host)}</strong>.`,"Sign in.","Come back here. Cinema finishes its setup by itself and this page updates within 30 seconds."],"Not connected. Tailscale is signed out on this computer.");
  if(phase==="node_sign_in_required"){
    const link=typeof setup?.sign_in_url==="string"&&/^https:\/\/login\.tailscale\.com\/[^\s"<>]+$/.test(setup.sign_in_url)?setup.sign_in_url:"";
    const a=status?.network_authorization;
    if(cluster&&(a?.holder_in_cluster===false||a?.configured===true&&typeof a.holder_reachable==="boolean")){
      // The key already exists: linking it here again would only move it.
      const name=sharingNodeName(cluster.nodes,a.holder_node_id),keeper=a.holder_node_id===a.node_id?"This server, which keeps the key,":name?esc(name)+", the server that keeps the key,":"The server that keeps the key";
      const manual=link?`<a href="${esc(link)}" target="_blank" rel="noopener noreferrer">sign Cinema's device in to Tailscale</a> yourself, as the same Tailscale user that owns your other Cinema devices.`:"";
      const list=a.holder_in_cluster===false?[SHARING_KEEPER_LEFT,manual?"Or "+manual:""]:a.holder_reachable?[keeper+" signs this server's device in by itself. This usually takes under a minute.",manual?"Or "+manual:""]:[keeper+" can't be reached, so it can't sign this server's device in.",manual?"You can "+manual:"Wait a few seconds for a sign-in link to appear here."];
      return steps("Cinema joins Tailscale as its own device."+(detail?" <span class=\"muted\">"+esc(detail)+"</span>":""),[...list,"This page updates within 30 seconds."].filter(Boolean),"Not connected. Cinema's Tailscale device isn't signed in yet.");
    }
    const linkAccount=`<button type="button" class="linkbtn" onclick="sharingOpen('network')"${busy?" disabled":""}>Link your Tailscale account</button>`;
    return steps("Cinema joins Tailscale as its own device. It needs nothing else on "+(setup?.container===true?"the Docker host":"this computer")+", only one sign-in."+(detail?" <span class=\"muted\">"+esc(detail)+"</span>":""),[linkAccount+" with an API key. Cinema then signs its device in by itself and keeps it signed in.",link?`Or <a href="${esc(link)}" target="_blank" rel="noopener noreferrer">sign Cinema's device in to Tailscale</a> yourself, as the same Tailscale user that owns your other Cinema devices.`:"Or wait a few seconds for a sign-in link to appear here.","This page updates within 30 seconds."],"Not connected. Cinema's Tailscale device isn't signed in yet.");
  }
  if(phase==="tailnet_locked")return steps("Tailnet Lock is on for your tailnet, and Cinema's new device has not been signed yet."+(detail?" <span class=\"muted\">"+esc(detail)+"</span>":""),["On one of your trusted Tailscale devices, run <code>tailscale lock status</code> to find Cinema's device.","Sign it with <code>tailscale lock sign</code> and its node key.","Cinema retries by itself."],"Not connected. Tailnet Lock is waiting for a signature.");
  if(phase==="port_conflict")return {kind:"bad",mark:"✗",title:"Almost ready. Other Cinemas can't reach this server yet.",lead:(who?`Tailscale is connected as <strong>${esc(who)}</strong>, but private`:"Private")+" port 32443 on this computer is already used by another Tailscale Serve rule.",steps:[`Remove the other Serve rule on port 32443 on <strong>${esc(host)}</strong>.`,"Choose Check again. Cinema sets up its own forwarding."],checks:[tailscale(true),sharingCheckHTML("bad","Reachable by other Cinemas","Port 32443 is in use by another rule"),...accountCheck],foot:foot+(foot?" · ":"")+"libraries shared with you still work",blocked:true};
  if(phase!=="ready")return steps(esc(message||"Cinema could not finish setting up its private connection.")+(detail?" <span class=\"muted\">"+esc(detail)+"</span>":""),["Follow the step above on this Cinema's host.","Come back here and choose Check again. Cinema also retries by itself."],"Not ready.");
  // Connected is claimed only from a fresh boolean observation of the host.
  if(typeof setup.tailscale_online!=="boolean"||checked==null)return {kind:"wait",mark:"…",title:"Tailscale is running. Checking the connection…",lead:"Cinema has set up forwarding but has not yet confirmed this computer's Tailscale connection. Sharing may already work.",foot,blocked:false};
  if(setup.tailscale_online===false)return {kind:"bad",mark:"✗",title:"Not connected. Tailscale is disconnected.",lead:(signed?signed+", but this":"This")+" computer isn't connected to your Tailscale network right now.",steps:["Check this computer's internet connection.",`Open Tailscale on <strong>${esc(host)}</strong> and choose Connect.`,"Cinema checks again every 30 seconds and reconnects by itself."],foot,blocked:true};
  const lead=[signed,server?"this server is "+server:""].filter(Boolean).join(" · ");
  const reach=!listening?sharingCheckHTML("bad","Reachable by other Cinemas","Cinema's sharing listener is "+String(status.listener).replaceAll("_"," ")):manifest===null?sharingCheckHTML("wait","Reachable by other Cinemas","Publishing this server's private address…"):sharingCheckHTML("ok","Reachable by other Cinemas","Private port 32443 forwards to Cinema and this server's address is published");
  const checks=[tailscale(true),reach,...accountCheck,...extra];
  if(!listening||manifest===null)return {kind:"wait",mark:"…",title:"Almost ready. Publishing this server's address…",lead,checks,foot,blocked:true};
  if(account.kind==="bad"||cleanup)return {kind:"warn",mark:"!",title:cluster&&account.kind!=="bad"?"Connected to Tailscale. Removing ended shares needs attention.":cluster?"Connected to Tailscale. The cluster's account link needs attention.":"Connected to Tailscale. One thing needs attention.",lead:lead+(lead?". ":"")+"Existing shares keep working.",checks,foot:foot+(foot?" · ":"")+"checks again every 30 seconds",blocked:false};
  return {kind:"ok",mark:"✓",title:"Connected to Tailscale. Sharing is ready.",lead,checks,foot:foot+(foot?" · ":"")+"checks again every 30 seconds",blocked:false};
}
// Which Tailscale carries this server's sharing, and the end of a switch. A
// container has no choice, and a server that reports none is an older one.
function sharingRouteHTML(s){
  const setup=s.status?.host_setup;if(!setup||setup.container===true||!["host","own_node","unresolved"].includes(setup.route))return "";
  const busy=!!s.busy,available=setup.own_node_available===true,old=typeof setup.retiring==="string"?setup.retiring:"";
  const button=(label,mode)=>sharingButton(label,`sharingConfirm('route','${mode}')`,busy);
  const wrap=body=>`<div id="sharing-route"><h3>How this server connects</h3>${body}</div>`;
  if(sharingConfirming('route',"own_node"))return wrap(sharingConfirmHTML("<strong>Use Cinema's own Tailscale device?</strong> Sharing keeps working as it does now until the new device is ready. After that, each person you share with accepts one new Tailscale link; their old connection works until you end it here.","Use Cinema's own device","sharingSetRoute('own_node')"));
  if(sharingConfirming('route',"host"))return wrap(sharingConfirmHTML("<strong>Use this computer's Tailscale?</strong> "+(setup.switching===true?"Sharing stays as it is now; nobody needs a new link.":old?"Cinema goes back to this computer's address, which still works for everyone who accepted it.":setup.route==="unresolved"?"If this server used this computer's Tailscale before, nobody needs a new link. If it used Cinema's own device, each person you share with loses the connection until they accept a new Tailscale link.":"Each person you share with must be able to reach this computer in Tailscale: they lose the connection until they accept a new Tailscale link.")+" Tailscale must be installed and signed in on this computer.","Use this computer's Tailscale","sharingSetRoute('host')"));
  if(sharingConfirming('route',"retire"))return wrap(sharingConfirmHTML(`<strong>End the old connection through ${esc(old)}?</strong> Anyone who hasn't accepted the new Tailscale link loses the libraries you share until they do. With a saved Tailscale API key, Cinema also stops sharing this computer with them; shares you made yourself stay in the Tailscale admin console.`,"End old connection","sharingRetireRoute()"));
  if(setup.route==="unresolved")return wrap(`<p>Cinema couldn't read which connection this server uses, so it isn't connecting to other Cinemas. Choose one.</p>${available?button("Use Cinema's own device","own_node"):""}${button("Use this computer's Tailscale","host")}`);
  if(setup.route==="host")return wrap(`<p>Through the Tailscale installed on this computer. People you share with can see this computer in Tailscale.</p>${available?`<p class="hint">Cinema can use a Tailscale device of its own instead. People you share with then reach only Cinema, and this computer doesn't need Tailscale.</p>${button("Use Cinema's own device","own_node")}`:""}${setup.own_node_kept===true?`<p class="hint">Cinema's own Tailscale device is offline but still in your tailnet.</p>${sharingButton("Remove Cinema's Tailscale device","sharingRemoveOwnNode()",busy)}`:""}`);
  if(setup.switching===true)return wrap(`<p>Moving to Cinema's own Tailscale device. Until it is ready, sharing keeps using this computer's Tailscale.</p>${button("Keep using this computer's Tailscale","host")}`);
  if(old)return wrap(`<p>Through Cinema's own Tailscale device. The old connection through <strong>${esc(old)}</strong> still works.</p><p class="sx-do">What to do</p><ol class="sx-steps"><li>Under Libraries you are sharing, choose New device link for each person and send it to them.</li><li>They open the link and accept it in Tailscale.</li><li>When everyone has, end the old connection.</li></ol>${button("End old connection","retire")}${button("Go back to this computer's Tailscale","host")}`);
  return wrap(`<p>Through Cinema's own Tailscale device. People you share with reach only Cinema, not this computer.</p>${button("Use this computer's Tailscale","host")}`);
}
const SHARING_ROUTE_REFUSED=Object.freeze({sharing_own_node_unavailable:"This Cinema was installed without its own Tailscale. Update Cinema first.",sharing_route_not_ready:"Cinema's own Tailscale device isn't ready, so the old connection was kept. Try again when it is.",sharing_route_last_address:"The old address is the only one published, so it was kept.",sharing_route_host_unavailable:"Tailscale on this computer isn't installed or didn't answer, so the connection was left as it is. Open Tailscale and try again.",sharing_generation_conflict:"Another server changed the addresses at the same time. Try again."});
async function sharingRouteWork(path,options,flash){
  await sharingWork(async(s)=>{
    s.confirm=null;
    try{await sharingRequest(path,{...options,capture:s.requestCapture});}
    catch(error){const plain=SHARING_ROUTE_REFUSED[error.code];throw plain?new Error(plain):error;}
    s.flash=flash;
    try{s.status=await sharingManagementRead("/sharing/status",s.requestCapture);}catch(_){/* The next refresh shows it. */}
  });
}
async function sharingSetRoute(route){await sharingRouteWork("/sharing/route",{method:"PUT",body:{route}},route==="host"?"This server uses this computer's Tailscale. Checking it takes a few seconds.":"Cinema is starting its own Tailscale device. This page updates by itself.");}
async function sharingRetireRoute(){await sharingRouteWork("/sharing/route/retire",{method:"POST",body:{}},"The old address is gone. Cinema stops sharing this computer in Tailscale within a minute or so; if the server that keeps the Tailscale API key runs an older Cinema, end those shares in the Tailscale admin console.");}
const SHARING_LINKS_REFUSED=Object.freeze({sharing_handoff_invalid_request:"The server that keeps the Tailscale API key runs an older Cinema. Update it first.",sharing_endpoints_unavailable:"No address of this Cinema is published yet. Wait until sharing is ready and try again.",sharing_generation_conflict:"Another server changed the addresses at the same time. Try again.",sharing_network_authorization_required:"Link your Tailscale account first, or share Cinema's device yourself in the Tailscale admin console.",sharing_network_device_mismatch:"The linked Tailscale account doesn't own every Cinema device. Sign them in as the same user.",sharing_network_outcome_unknown:"Tailscale didn't confirm an earlier link for this person. Check the device's shares in the Tailscale admin console, or send a new invitation.",sharing_handoff_rate_limited:"Wait a few seconds and try again."});
async function sharingDeviceLinks(id){
  await sharingWork(async(s)=>{
    s.confirm=null;s.deviceLinks=null;let reply;
    try{reply=await sharingRequest("/sharing/exports/"+sharingUUID(id)+"/device-links",{method:"POST",body:{},capture:s.requestCapture});}
    catch(error){const plain=SHARING_LINKS_REFUSED[error.code];throw plain?new Error(plain):error;}
    sharingNetworkRows(reply?.shares);
    if(!Array.isArray(reply.accepted))throw new Error("Invalid private connection response");
    s.deviceLinks={id,shares:reply.shares,more:reply.more===true};
  });
}
function sharingDeviceLinksHTML(s,id,name){
  const links=s.deviceLinks;if(links?.id!==id)return "";
  const more=links.more?"<p>Tailscale was too slow to reach every server. Once they have accepted what you sent, ask for links again to continue.</p>":"";
  if(!links.shares.length&&more)return `<div class="sx-panel">${more}</div>`;
  if(!links.shares.length)return `<div class="sx-panel"><p>${esc(name)} has already accepted this Cinema's Tailscale ${sharingReadyNodes(s).length>1?"devices":"device"}. Nothing to send.</p></div>`;
  return `<div class="sx-panel"><p>Send ${links.shares.length>1?"these links":"this link"} to ${esc(name)}. They open ${links.shares.length>1?"each one":"it"} and accept the device with the Tailscale account their Cinema uses. Each link works once and isn't shown again.</p>${links.shares.map(r=>`<p><strong>${esc(r.ts_fqdn)}</strong><br><code>${esc(r.invite_url)}</code></p>`).join("")}${more}</div>`;
}
function sharingTailscaleHTML(s){
  // A cluster splits the card: what the whole cluster shares, then each server.
  const cluster=sharingClustered(),split=cluster&&!s.nodesUnsupported;
  const scope=split?{nodes:s.nodes}:null,m=sharingTailscaleModel(s.status,s.busy,scope);
  const steps=m.steps?`<p class="sx-do">What to do</p><ol class="sx-steps">${m.steps.map(x=>`<li>${x}</li>`).join("")}</ol>`:"";
  const network=s.editor?.mode==="network"?`<div class="sx-panel">${sharingEditorHTML(s.editor)}</div>`:"";
  const checks=m.checks?.length?`<ul class="sharing-checks sx-checks">${m.checks.join("")}</ul>`:"";
  const stranded=sharingStrandedHTML(s);
  const body=split?`<h3>This cluster</h3><p class="hint">The same on every server.</p><ul class="sharing-checks sx-checks">${sharingAccountCheck(s.status,s.busy,scope).html}${sharingCleanupCheck(s.status,s.busy)?.html||""}</ul>${stranded}${network}<h3>Servers in this cluster</h3><p class="hint">Each server has its own Tailscale device. The status at the top of this card is for the server showing this page.</p>${checks}${sharingNodesHTML(s)}`
    :checks+stranded+(cluster?'<p class="hint">Libraries and addresses are shared by the whole cluster; these checks are for the server showing this page.</p>':"")+network;
  return `<div id="sharing-connection">${sharingCard(sharingCardHead("Tailscale connection")+`<div class="sx-status ${m.kind}" role="status"><span class="sx-status-mark" aria-hidden="true">${m.mark}</span><div class="sx-status-body"><h3>${esc(m.title)}</h3><p>${m.lead}</p>${steps}</div></div>${body}${sharingRouteHTML(s)}<div class="sx-statusfoot"><span class="muted">${esc(m.foot||"")}</span>${sharingButton(s.checking?"Checking…":"Check again","sharingCheckAgain()",!!s.checking)}</div>`)}</div>`;
}
async function sharingCheckAgain(){
  const s=SHARING_MANAGEMENT;if(!s||s.checking||!sharingCurrent(s.capture))return;
  const capture={...s.capture,observationState:s,observationGeneration:s.observationGeneration??0};s.checking=true;s.nodesAt=0;sharingPaintObservation();
  let status=null;try{status=await sharingManagementRead("/sharing/status",capture);}catch(error){status={...s.status,observation_error:error.message};}
  if(SHARING_MANAGEMENT!==s||!sharingCurrent(s.capture))return;
  s.checking=false;if(status)s.status=status;sharingPaintObservation();
}
// Whether each Tailscale device share this node issued has been accepted.
function sharingShareRows(status){
  const shares=status?.network_authorization?.shares;return Array.isArray(shares)?shares.slice(0,16).filter(r=>r&&typeof r.invitation_id==="string"&&Array.isArray(r.shares)):[];
}
function sharingShareLine(status,invitationId){
  const row=sharingShareRows(status).find(r=>r.invitation_id===invitationId);if(!row)return "";
  const all=row.shares;if(!all.length)return "";
  return all.every(x=>x.accepted===true)?"Tailscale share accepted":all.some(x=>x.accepted===false)?"Tailscale share not accepted yet":"Tailscale share could not be checked";
}
function sharingLocalNames(ids){const names=SHARING_MANAGEMENT?.localLibraries;return ids.map(id=>names?.get(id)||"a library that no longer exists");}
function sharingConfirmHTML(text,yes,action){return `<div class="sx-confirm" role="alertdialog" aria-label="${esc(yes)}"><p>${text}</p><div class="sx-row-actions">${sharingButton(yes,action,SHARING_MANAGEMENT?.busy,"sx-danger sm")}${sharingButton("Keep it","sharingConfirm(null)",SHARING_MANAGEMENT?.busy)}</div></div>`;}
function sharingConfirm(kind,id=""){const s=SHARING_MANAGEMENT;if(!s||s.busy||!sharingCurrent(s.capture))return;if(kind&&s.editor&&!s.editor.busy){sharingQRStop();sharingStopConnection();s.editor=null;s.revision++;}s.confirm=kind?{kind,id}:null;s.notice=null;s.flash="";sharingPaint();}
function sharingConfirming(kind,id){const c=SHARING_MANAGEMENT?.confirm;return !!c&&c.kind===kind&&c.id===id;}
// An editor belongs to a row by identity, not object: a reload replaces it.
function sharingEditorIn(modes,row){const e=SHARING_MANAGEMENT?.editor,key=r=>r?.import?.id??r?.grant?.id;return !!e&&modes.includes(e.mode)&&(row===undefined||key(e.row)===key(row));}
function sharingInvitationsHTML(s,blocked){
  // A created invitation carries the cluster's published addresses, so any
  // ready server is enough; accepting one still needs this server connected.
  const ready=sharingReadyNodes(s),createBlocked=blocked&&!ready.length;
  const tools=sharingButton("Create invitation","sharingOpen('invite')",s.busy||createBlocked||sharingEditorIn(["invite"]),"primary sm")+sharingButton("Accept invitation","sharingOpen('import')",s.busy||blocked||sharingEditorIn(["import"]));
  const other=ready.find(n=>n.is_self!==true)||ready[0];
  let body=!blocked?"":createBlocked?'<p class="hint sx-blocked">Creating and accepting invitations needs Tailscale connected. See the status above.</p>':`<p class="hint sx-blocked">Accepting or approving an invitation needs Tailscale connected on this server. Open ${esc(sharingNodeName([other],other.node_id)||"a ready server")} to do that.</p>`;
  if(sharingEditorIn(["invite","import","repair"]))body+=`<div class="sx-panel">${sharingEditorHTML(s.editor)}</div>`;
  if(s.invitation)body+=sharingQRResultHTML(s);
  const rows=[];
  s.exports.forEach((row,i)=>{
    if(row.grant.state!=="pending")return;
    const name=row.recipient_name||"Another Cinema",libs=sharingList(sharingLocalNames(row.library_ids)),id=row.grant.id;
    if(sharingConfirming("decline",id)){rows.push(sharingRowHTML(sharingMarkHTML(name,id),name+" wants to connect",sharingPill("Needs your approval","acc"),"","",sharingConfirmHTML(`<strong>Decline ${esc(name)}?</strong> Their Cinema gets nothing and the invitation they used stops working.`,"Decline",`sharingDelete('export','${id}')`),"sx-deleting"));return;}
    const approving=sharingEditorIn(["approve"],row)?s.editor:null,refused=s.approveErrors?.[id]||"";
    const code=`<label class="sx-inline" for="sharing-approve-${id}">Pairing code<input id="sharing-approve-${id}" type="text" placeholder="16 characters" autocomplete="off" autocapitalize="none" spellcheck="false" maxlength="19" value="${esc(s.approveText[id]||"")}" oninput="sharingApproveText('${id}',this.value)"${s.busy?" disabled":""}></label>${approving?.error||refused?`<p role="alert">${esc(approving?.error||refused)}</p>`:""}`;
    rows.push(sharingRowHTML(sharingMarkHTML(name,id),name+" wants to connect",sharingPill("Needs your approval","acc"),`Used your invitation, for ${esc(libs)}. Ask ${esc(name)} for the pairing code on their screen and type it here.`,sharingButton(approving?.busy?"Approving…":"Approve",`sharingApprove(${i})`,s.busy||blocked,"primary sm")+sharingButton("Decline",`sharingConfirm('decline','${id}')`,s.busy),code));
  });
  for(const inv of s.invitations){
    const libs=sharingList(sharingLocalNames(inv.library_ids)),share=sharingShareLine(s.status,inv.id);
    if(sharingConfirming("invitation",inv.id)){rows.push(sharingRowHTML('<span class="shared-source-mark sx-mark-plain" aria-hidden="true">✉</span>',"Invitation for "+libs,sharingPill("Sent · not used yet"),"","",sharingConfirmHTML("<strong>Revoke this invitation?</strong> Whoever has it can no longer use it.","Revoke",`sharingDelete('invitation','${inv.id}')`),"sx-deleting"));continue;}
    const current=s.invitation?.id===inv.id;
    rows.push(sharingRowHTML('<span class="shared-source-mark sx-mark-plain" aria-hidden="true">✉</span>',"Invitation for "+libs,sharingPill("Sent · not used yet"),esc(["Created "+sharingAgo(inv.created_at_ms),sharingUntil(inv.expires_at_ms),share].filter(Boolean).join(" · ")),(current?"":"")+sharingButton("Revoke",`sharingConfirm('invitation','${inv.id}')`,s.busy,"danger sm")));
  }
  s.imports.forEach((row,i)=>{
    const r=row.import;if(!["claiming","pending"].includes(r.state))return;
    const name=r.source_name||"The other Cinema";
    if(sharingConfirming("import",r.id)){rows.push(sharingRowHTML(sharingMarkHTML(name,r.id),name,sharingPill("Waiting for their approval","warn"),"","",sharingConfirmHTML(`<strong>Cancel the connection to ${esc(name)}?</strong> To connect again you need a new invitation.`,"Cancel connection",`sharingDelete('import','${r.id}')`),"sx-deleting"));return;}
    const pending=r.state==="pending";
    rows.push(sharingRowHTML(sharingMarkHTML(name,r.id),name,sharingPill(pending?"Waiting for their approval":"Connecting…","warn"),pending?`You accepted this invitation. Send ${esc(name)} this code so they can approve it on their Sharing page:`:"Contacting the other Cinema to request pairing. This page updates by itself.",(pending?sharingButton("Copy code",`sharingCopyCode(${i})`,s.busy):"")+sharingButton("Cancel",`sharingConfirm('import','${r.id}')`,s.busy,"danger sm"),pending?`<code class="sx-code">${esc(sharingCode4(row.pairing_code))}</code>`:""));
  });
  if(!rows.length&&!s.invitation&&!sharingEditorIn(["invite","import","repair"]))body+='<p class="sx-empty">No pending invitations. Create one to share your libraries, or accept one that someone sent you.</p>';
  if(rows.length)body+=`<div class="sx-list">${rows.join("")}</div>`;
  if(s.copyNotice)body+=`<p role="status" class="hint">${esc(s.copyNotice)}</p>`;
  body+=sharingNoticeHTML(s,"invitation");
  return sharingCard(sharingCardHead("Invitations","Invitations stay here until both owners have finished connecting. After that the share moves to one of the lists below.",tools)+body,"sharing-invitations");
}
function sharingApproveText(id,value){const s=SHARING_MANAGEMENT;if(!s||s.busy)return;s.approveText[id]=String(value).replace(/\s+/g,"").toLowerCase();}
// The typed code stays the safeguard: approval is never automatic.
async function sharingApprove(index){
  const s=SHARING_MANAGEMENT,row=s?.exports[index];if(!row||s.busy||!sharingCurrent(s.capture))return;
  const text=s.approveText[row.grant.id]||"";
  s.approveErrors=s.approveErrors||Object.create(null);delete s.approveErrors[row.grant.id];
  await sharingOpen("approve",index);if(SHARING_MANAGEMENT!==s||s.editor?.row!==row)return;
  sharingEdit("text",text);await sharingSave();
  // The approve editor has no panel of its own: a refusal is shown on the
  // row and the editor closes, so refreshes and other rows keep working.
  if(SHARING_MANAGEMENT===s&&s.editor?.mode==="approve"&&!s.editor.busy){const e=s.editor;if(e.error)s.approveErrors[row.grant.id]=e.error;s.editor=null;s.revision++;sharingPaint();}
}
async function sharingCopyCode(index){
  const s=SHARING_MANAGEMENT,row=s?.imports[index];if(!row||!sharingCurrent(s.capture))return;
  let copied=false;try{await navigator.clipboard.writeText(row.pairing_code);copied=true;}catch{}
  if(SHARING_MANAGEMENT!==s||!sharingCurrent(s.capture))return;
  s.copyNotice=copied?"Pairing code copied.":"Automatic copy is unavailable. Select the code and copy it.";sharingPaint();
}
// Delete removes a share from every list in both directions. The server keeps
// a hidden record so the old credential stays refused.
async function sharingDelete(kind,id){
  await sharingWork(async(s)=>{
    sharingUUID(id);const c=s.requestCapture;
    if(kind==="import")await sharingMutation("/sharing/imports/"+id,"DELETE",null,c,"disabled");
    else if(kind==="export")await sharingMutation("/sharing/exports/"+id,"DELETE",null,c,"revoked");
    else if(kind==="invitation"){await sharingMutation("/sharing/invitations/"+id,"DELETE",null,c,"cancelled");if(s.invitation?.id===id){sharingQRForget(s.invitation);s.invitation=null;}}
    else throw new Error("Unsupported Sharing delete");
    const name=kind==="import"?s.imports.find(r=>r.import.id===id)?.import.source_name:kind==="export"?s.exports.find(r=>r.grant.id===id)?.recipient_name:"";
    s.confirm=null;s.notice={kind:kind==="invitation"?"invitation":kind,text:kind==="invitation"?"Invitation revoked.":name?`Deleted the share ${kind==="import"?"from":"with"} ${name}. It no longer appears anywhere; the activity log keeps the record.`:""};
    s.ended=s.ended.filter(n=>n.id!==id);
    s.imports=s.imports.filter(r=>r.import.id!==id);s.exports=s.exports.filter(r=>r.grant.id!==id);s.invitations=s.invitations.filter(r=>r.id!==id);
    // The delete is confirmed; a failed follow-up read only delays the lists.
    try{await sharingRefreshLists(s,c);}catch(_){s.notice.text+=" The lists refresh by themselves shortly.";}
  });
}
async function sharingRefreshLists(s,capture){
  const [imports,exports,invitations]=await Promise.all([sharingManagementRead("/sharing/imports",capture),sharingManagementRead("/sharing/exports",capture),sharingManagementRead("/sharing/invitations",capture)]);
  if(!sharingCurrent(capture))throw new Error("Sharing edit changed");
  s.imports=imports.imports;s.exports=exports.exports;s.next=exports.next??null;s.invitations=invitations.invitations;s.ended=sharingEndedNotices(imports,exports);
}
function sharingEndedHTML(s,kind){
  return s.ended.filter(n=>n.kind===kind).map(n=>`<div class="sx-note" role="status"><span><strong>${kind==="import"?`The share from ${esc(n.name)} ended.`:`${esc(n.name)} ended the share.`}</strong> ${kind==="import"?"The other Cinema stopped it or declined the connection; anything it shared was removed from this server.":"Their Cinema no longer uses it, so it was removed from this list."}</span>${sharingButton("Dismiss",`sharingDelete('${kind}','${n.id}')`,s.busy)}</div>`).join("");
}
const SHARING_IMPORT_CONNECTION={responding:"Reachable",unavailable:"Not reachable",identity_mismatch:"Reached a different Cinema",credential_rejected:"Refused this connection's credential",protocol_unsupported:"Incompatible Cinema version",invalid_response:"Invalid sharing response"};
function sharingImportObservation(s,id){return (Array.isArray(s.status?.imports)?s.status.imports:[]).find(o=>o&&o.import_id===id);}
function sharingNoticeHTML(s,kind){return s.notice?.kind===kind&&s.notice.text?`<div class="sx-toast" role="status">${esc(s.notice.text)}</div>`:"";}
function sharingImportsHTML(s,blocked){
  const head=sharingCardHead("Libraries shared with you","From other Cinemas. Choose who on this server can watch each one.")+sharingNoticeHTML(s,"import");
  const active=s.imports.map((row,i)=>({row,i})).filter(({row})=>row.import.state==="active");
  const notices=sharingEndedHTML(s,"import");
  if(!active.length)return sharingCard(head+notices+'<p class="sx-empty">Nothing is shared with you yet. When someone sends you an invitation, choose Accept invitation above.</p>',"sharing-imports");
  const rows=active.map(({row,i})=>{
    const r=row.import,name=r.source_name||"Shared source",d=s.details[r.id],observed=sharingImportObservation(s,r.id),check=s.checks?.[r.id];
    const connection=typeof observed?.connection==="string"&&observed.connection!=="unknown"?observed.connection:"";
    const reachable=connection==="responding";
    const pill=blocked?sharingPill("Unavailable · Tailscale disconnected","warn"):connection?sharingPill(Object.hasOwn(SHARING_IMPORT_CONNECTION,connection)?SHARING_IMPORT_CONNECTION[connection]:connection.replaceAll("_"," "),reachable?"ok":"bad"):sharingPill("Checking…");
    const libs=d?.libraries||[],viewers=d?.viewers??null;
    const facts=[libs.length?`${libs.length} ${libs.length===1?"library":"libraries"} · ${libs.map(l=>l.name).join(", ")}`:d?.error?"Libraries unavailable right now":d?"No libraries":"Loading libraries…",viewers!=null?`${viewers} ${viewers===1?"viewer":"viewers"}`:""].filter(Boolean).join(" · ");
    const reason=!blocked&&connection&&!reachable?(check?.busy?" · checking…":check?.diagnosis?" · "+esc([check.diagnosis.summary,check.diagnosis.next_step].filter(Boolean).join(" ")):check?.error?" · "+esc(check.error):""):"";
    if(sharingConfirming("import",r.id))return sharingRowHTML(sharingMarkHTML(name,r.id),name,pill,esc(facts),"",sharingConfirmHTML(`<strong>Delete “${esc(name)}”?</strong> ${libs.length?`${libs.length===1?"Its library":"Its libraries"}, ${esc(sharingList(libs.map(l=>l.name)))}, ${libs.length===1?"disappears":"disappear"}${viewers?` for ${viewers} ${viewers===1?"viewer":"viewers"}`:""} on this server, and`:"This"} this Cinema stops connecting to theirs. To get it back you need a new invitation.`,"Delete share",`sharingDelete('import','${r.id}')`),"sx-deleting");
    const open=s.openRows?.has(r.id),sub=libs.length?`<div class="sx-sub"><div class="sx-subrow sx-subhead"><span>Library</span><span>Who can watch</span></div>${libs.map(l=>`<div class="sx-subrow"><span><strong>${esc(l.name)}</strong></span><span class="muted">${esc(l.who.length?l.who.join(", "):"Nobody yet")}</span></div>`).join("")}</div>`:"";
    const extra=(libs.length?`<button type="button" class="linkbtn sx-disclose" aria-expanded="${!!open}" onclick="sharingToggleRow('${r.id}')">${open?"Hide libraries ‹":"Show libraries ›"}</button>${open?sub:""}`:"")+(sharingEditorIn(["matrix","rotate","endpoints","code"],row)?`<div class="sx-panel">${sharingEditorHTML(s.editor)}</div>`:"");
    const more=`<details class="sx-more" data-keep="more-${r.id}"><summary class="ghost sm" aria-label="More for ${esc(name)}">⋯</summary><div class="sx-menu" role="menu">${sharingButton("Use a new invitation",`sharingOpen('repair',${i})`,s.busy||blocked)}${sharingButton("Replace credential",`sharingOpen('rotate',${i})`,s.busy||blocked)}${sharingButton("Source addresses",`sharingOpen('endpoints',${i})`,s.busy)}</div></details>`;
    const actions=(!blocked&&connection&&!reachable?sharingButton(check?.busy?"Checking…":"Check now",`sharingCheckImport(${i})`,!!check?.busy):"")+sharingButton("Viewers",`sharingOpen('matrix',${i})`,s.busy)+sharingLimitsButton(s,"imports/"+r.id)+sharingButton("Rename",`sharingRenameManaged('import',${i})`,s.busy)+sharingButton("Delete",`sharingConfirm('import','${r.id}')`,s.busy,"danger sm")+more;
    return sharingRowHTML(sharingMarkHTML(name,r.id),name,pill,esc(facts)+reason,actions,sharingLimitsRow(s,"imports/"+r.id,name)+extra);
  }).join("");
  return sharingCard(head+notices+`<div class="sx-list">${rows}</div>`,"sharing-imports");
}
function sharingToggleRow(id){const s=SHARING_MANAGEMENT;if(!s)return;s.openRows=s.openRows||new Set();if(s.openRows.has(id))s.openRows.delete(id);else s.openRows.add(id);sharingPaint();}
// Offered on either connection: a switch in both directions needs new links.
function sharingOffersDeviceLinks(s){const setup=s.status?.host_setup;return ["host","own_node"].includes(setup?.route)&&setup.switching!==true&&setup.state==="ready";}
function sharingExportsHTML(s){
  const head=sharingCardHead("Libraries you are sharing","With other Cinemas. Each one sees only the libraries you choose.");
  const active=s.exports.map((row,i)=>({row,i})).filter(({row})=>row.grant.state==="active");
  const notices=sharingEndedHTML(s,"export"),toast=sharingNoticeHTML(s,"export");
  if(!active.length)return sharingCard(head+notices+'<p class="sx-empty">You aren\'t sharing anything yet. Choose Create invitation above to share libraries with another Cinema.</p>'+toast,"sharing-exports");
  const rows=active.map(({row,i})=>{
    const name=row.recipient_name||"Recipient",id=row.grant.id,names=sharingLocalNames(row.library_ids);
    const sub=`${names.length} ${names.length===1?"library":"libraries"} · ${esc(names.join(", "))}`;
    if(sharingConfirming("export",id))return sharingRowHTML(sharingMarkHTML(name,id),name,sharingPill("Sharing","ok"),sub,"",sharingConfirmHTML(`<strong>Delete the share with ${esc(name)}?</strong> ${esc(name)}'s Cinema loses ${esc(sharingList(names))} right away, including anything playing now. To share again you send a new invitation.`,"Delete share",`sharingDelete('export','${id}')`),"sx-deleting");
    const editor=sharingEditorIn(["scope"],row)?`<div class="sx-panel">${sharingEditorHTML(s.editor)}</div>`:"";
    return sharingRowHTML(sharingMarkHTML(name,id),name,sharingPill("Sharing","ok"),sub,sharingButton("Libraries",`sharingOpen('scope',${i})`,s.busy)+sharingLimitsButton(s,"exports/"+id)+sharingButton("Rename",`sharingRenameManaged('export',${i})`,s.busy)+(sharingOffersDeviceLinks(s)?sharingButton("New device link",`sharingConfirm('links','${id}')`,s.busy):"")+sharingButton("Delete",`sharingConfirm('export','${id}')`,s.busy,"danger sm"),sharingLimitsRow(s,"exports/"+id,name)+editor+(sharingConfirming('links',id)?sharingConfirmHTML(`<strong>Make a new device link for ${esc(name)}?</strong> A link you sent them before that they haven't accepted stops working.`,"New device link",`sharingDeviceLinks('${id}')`):"")+sharingDeviceLinksHTML(s,id,name));
  }).join("");
  return sharingCard(head+notices+`<div class="sx-list">${rows}</div>`+toast,"sharing-exports");
}
// Row facts and the activity log are read once the page is shown, from the
// page's own timer, so a retired page never starts them.
function sharingScheduleBackground(log){
  const s=SHARING_MANAGEMENT;if(!s||!sharingCurrent(s.capture)||typeof setTimeout!=="function")return;
  s.backgroundLog=s.backgroundLog||log;if(s.backgroundTimer!=null)return;
  s.backgroundTimer=setTimeout(()=>{s.backgroundTimer=null;if(SHARING_MANAGEMENT!==s||!sharingCurrent(s.capture))return;const log=s.backgroundLog;s.backgroundLog=false;void sharingLoadLimits(s);void sharingLoadDetails();void sharingLoadNodes();if(log)void sharingLoadLog();},0);
}
// Library names and viewer counts for each share, read once per page.
async function sharingLoadDetails(){
  const s=SHARING_MANAGEMENT;if(!s||!sharingCurrent(s.capture))return;
  const capture={...s.capture};
  if(!s.localLibraries&&!s.localLoading){
    s.localLoading=true;
    sharingRequest("/libraries",{capture}).then(rows=>{if(SHARING_MANAGEMENT!==s||!sharingCurrent(capture))return;sharingLocalRows(rows,"name");s.localLibraries=new Map(rows.map(r=>[r.id.toString(),r.name]));sharingPaint();}).catch(()=>{}).finally(()=>{s.localLoading=false;});
  }
  const users=s.users||(s.users=sharingRequest("/users",{capture}).then(rows=>sharingLocalRows(rows,"username")).catch(()=>[]));
  const pending=s.imports.filter(row=>row.import.state==="active"&&!s.details[row.import.id]).slice(0,32);
  let next=0;
  await Promise.allSettled(Array.from({length:Math.min(4,pending.length)},async()=>{
    while(next<pending.length&&SHARING_MANAGEMENT===s&&sharingCurrent(capture)){
      const row=pending[next++],id=row.import.id,base="/sharing/imports/"+sharingUUID(id);s.details[id]={loading:true};
      let detail;
      try{
        const [snapshot,scope,viewers]=await Promise.all([sharingRequest(base+"/assignments",{capture}),sharingRequest(base+"/libraries",{capture}).catch(()=>null),users]);
        const names=new Map((viewers||[]).map(v=>[v.id,v.username]));sharingAssignments(snapshot.assignments);
        const groups=new Map(snapshot.assignments.map(g=>[g.library_id,g.user_ids]));
        const libraries=Array.isArray(scope?.libraries)?scope.libraries.filter(l=>typeof l?.name==="string"&&sharedCatalogueId(l.library_id)).map(l=>({library_id:l.library_id,name:l.name,who:(groups.get(l.library_id)||[]).map(u=>names.get(u)||"A removed user")})):[];
        detail={libraries,viewers:new Set(snapshot.assignments.flatMap(g=>g.user_ids.map(String))).size,error:!scope};
      }catch(error){detail={libraries:[],viewers:null,error:true};}
      if(SHARING_MANAGEMENT!==s||!sharingCurrent(capture))return;
      s.details[id]=detail;sharingPaint();
    }
  }));
}
async function sharingCheckImport(index){
  const s=SHARING_MANAGEMENT;if(!s||!sharingCurrent(s.capture))return;
  const row=s.imports[index];if(!row)return;const id=sharingUUID(row.import.id),capture={...s.capture};
  s.checks=s.checks||Object.create(null);if(s.checks[id]?.busy)return;
  s.checks[id]={busy:true};sharingPaint();
  let result;
  try{const r=await sharingRequest("/sharing/imports/"+id+"/connection",{capture});const d=sharingDiagnosis(r?.diagnosis);if(!d)throw new Error("The connection check returned no result. Try again.");result={busy:false,diagnosis:d};}
  catch(error){result={busy:false,error:error.message};}
  if(SHARING_MANAGEMENT!==s||!sharingCurrent(capture))return;
  s.checks[id]=result;sharingPaint();return result;
}
// Explain a failing saved connection once per page without a click.
function sharingAutoCheck(){
  const s=SHARING_MANAGEMENT;if(!s||!sharingCurrent(s.capture))return;
  s.autoChecked=s.autoChecked||new Set();
  s.imports.forEach((row,i)=>{
    const o=sharingImportObservation(s,row.import.id);
    if(o&&typeof o.connection==="string"&&!["responding","unknown"].includes(o.connection)&&!s.autoChecked.has(row.import.id)&&s.autoChecked.size<4){s.autoChecked.add(row.import.id);sharingCheckImport(i);}
  });
}
function sharingLogHTML(s){
  const log=s.log,problems=s.logFilter==="warn";
  const tools=`<select class="every" aria-label="Show" onchange="sharingLogFilter(this.value)"${log?.busy?" disabled":""}><option value="info"${problems?"":" selected"}>Everything</option><option value="warn"${problems?" selected":""}>Problems only</option></select>`;
  const entries=log?.entries||[],shown=s.logAll?entries:entries.slice(0,7);
  const body=!log||log.busy&&!entries.length?'<p role="status" class="muted">Loading…</p>':log.error?`<p role="alert">${esc(log.error)}</p>`:entries.length?`<ol class="sharing-log-entries sx-log">${shown.map(e=>{const bad=e.level!=="INFO"&&e.level!=="DEBUG";return `<li class="sharing-log-${bad?"warn":"info"}"><time>${esc(sharingAgo(e.ts_ms)||new Date(e.ts_ms).toLocaleString())}</time> ${bad?"<strong>Problem</strong> ":""}${esc(e.message)}</li>`;}).join("")}</ol><div class="sx-statusfoot"><span class="muted">Showing ${shown.length===entries.length?"all "+entries.length:"the latest "+shown.length}</span>${shown.length<entries.length?sharingButton("Show older","sharingLogMore()"):""}</div>`:`<p class="sx-empty">${problems?"No problems":"No sharing activity"} recorded since this server started.</p>`;
  return sharingCard(sharingCardHead("Activity","What happened with sharing on this server, newest first.",tools)+body,"sharing-activity");
}
function sharingLogFilter(level){const s=SHARING_MANAGEMENT;if(!s||!["info","warn"].includes(level))return;s.logFilter=level;s.logAll=false;sharingLoadLog();}
function sharingLogMore(){const s=SHARING_MANAGEMENT;if(!s)return;s.logAll=true;sharingPaint();}
async function sharingLoadLog(){
  const s=SHARING_MANAGEMENT;if(!s||!sharingCurrent(s.capture)||s.log?.busy)return;
  const capture={...s.capture},level=s.logFilter==="warn"?"warn":"info";s.log={busy:true,entries:s.log?.entries||[]};sharingPaint();
  let log;
  try{
    const rows=await sharingRequest(`/system/logs?scope=sharing&level=${level}&limit=300`,{capture});
    if(!Array.isArray(rows)||rows.length>300)throw new Error("The sharing log could not be read");
    const entries=rows.filter(r=>r&&typeof r.level==="string"&&typeof r.message==="string").map(r=>({ts_ms:Number(r.ts_ms),level:r.level.slice(0,8).toUpperCase(),message:r.message.slice(0,2000)})).reverse();
    log={busy:false,entries};
  }catch(error){log={busy:false,entries:[],error:error.message};}
  if(SHARING_MANAGEMENT!==s||!sharingCurrent(capture))return;
  s.log=log;sharingPaint();
}
// Check everything: this server's status and each source's connection. This
// server cannot test a recipient's side.
async function sharingCheckEverything(){
  const s=SHARING_MANAGEMENT;if(!s||s.everything?.busy||!sharingCurrent(s.capture))return;
  s.everything={busy:true,rows:[]};sharingPaint();
  await sharingCheckAgain();
  const results=[];
  for(const [i,row] of s.imports.entries()){if(row.import.state!=="active")continue;const r=await sharingCheckImport(i);if(SHARING_MANAGEMENT!==s)return;results.push({name:row.import.source_name||"Shared source",result:r});}
  if(SHARING_MANAGEMENT!==s||!sharingCurrent(s.capture))return;
  const m=sharingTailscaleModel(s.status);
  s.everything={busy:false,rows:[sharingCheckHTML(m.kind==="ok"?"ok":m.kind==="warn"?"wait":"bad","This server",m.title),...results.map(({name,result})=>sharingCheckHTML(result?.diagnosis?.connected?"ok":"bad",name,result?.diagnosis?[result.diagnosis.summary,result.diagnosis.connected?"":result.diagnosis.next_step].filter(Boolean).join(" "):result?.error||"Could not be checked")),...s.exports.filter(r=>r.grant.state==="active").map(r=>sharingCheckHTML("wait",r.recipient_name||"Recipient","This server can't test their side; they see problems on their own Sharing page"))]};
  sharingPaint();
}
// Internal identifiers live only in diagnostics, never on the page.
async function sharingCopyDiagnostics(){
  const s=SHARING_MANAGEMENT;if(!s||!sharingCurrent(s.capture))return;
  // Tailscale's free text can identify a device or account. Keep the HTTP
  // status and error code for support without changing the on-screen answer.
  let status=s.status??null;
  if(status?.network_authorization?.last_error_message){
    status={...status,network_authorization:{...status.network_authorization,last_error_message:"(hidden)"}};
  }
  const text=sharingJSONString({generated_at_ms:BigInt(Date.now()),status,imports:s.imports.map(r=>({...r,pairing_code:"(hidden)"})),exports:s.exports.map(r=>({...r,pairing_code:"(hidden)"})),invitations:s.invitations,ended:s.ended.map(n=>({...n}))});
  let copied=false;try{await navigator.clipboard.writeText(text);copied=true;}catch{}
  if(SHARING_MANAGEMENT!==s||!sharingCurrent(s.capture))return;
  s.diagnosticsNotice=copied?"Diagnostics copied. Review names and addresses before sharing.":"Automatic copy is unavailable here.";sharingPaint();
}
// Orphaned shared-playback routes this node recovers after a crash. An
// observation of this node only; a stranded route keeps its exact lineage.
function sharingRecoveryHTML(status){
  const r=status&&status.receiver_recovery;if(!r||typeof r!=="object")return "";
  const scanned=r.last_scan_at_ms==null?"not yet scanned":"last scan "+new Date(Number(r.last_scan_at_ms)).toLocaleTimeString();
  const stranded=Array.isArray(r.stranded)?r.stranded:[],flight=Array.isArray(r.in_flight)?r.in_flight.length:0;
  return `<p>Playback recovery: ${esc(scanned)} · ${esc(String(r.retired_total??0))} retired · ${esc(String(flight))} in progress · ${esc(String(stranded.length))} stranded</p>`+(stranded.length?`<ul>${stranded.map(s=>`<li>${esc(String(s.incarnation_id))}: ${esc(String(s.reason).replaceAll("_"," "))}</li>`).join("")}</ul>`:"");
}
function sharingAddressesHTML(s){
  const status=s.status,known=status&&Object.hasOwn(status,"address_manifest"),manifest=known?status.address_manifest:null;
  const pin=status?.certificate?.spki_sha256,certificate=typeof pin==="string"&&/^[0-9a-f]{64}$/.test(pin);
  const automatic=typeof status?.host_setup?.message==="string";
  const address=known?(manifest===null?(automatic?"Missing — Cinema is preparing this host’s addresses":"Missing — configure addresses before creating an invitation"):"Configured — reachability has not been verified"):"Not verified — address information could not be read";
  const editing=sharingEditorIn(["manifest"]);
  return `<ul><li>Sharing listener on this server: ${status?.listener==="listening"?"listening":esc(String(status?.listener||"not confirmed").replaceAll("_"," "))}</li><li>This server’s sharing certificate pin: ${certificate?"<code>"+esc(pin)+"</code>":"not observed"}</li><li>Cinema gateway addresses: ${address}.</li></ul>${editing?`<div class="sx-panel">${sharingEditorHTML(s.editor)}</div>`:sharingButton(automatic?"Edit this Cinema’s addresses":"Configure this Cinema’s addresses","sharingOpen('manifest')",s.busy)}`;
}
function sharingReadinessHTML(s){
  const r=s.readiness;if(!r||typeof devReq!=="function")return "";
  return '<p class="hint">Advice only. These never stop you turning sharing on: your choice is saved even when setup needs attention.</p>'+devReq(r,"cinema_sharing","source_activation","Current Source activation","Source activation is pending during the rolling upgrade. It completes automatically once cluster compatibility and authority checks pass; a coordinated restart is not required. Readiness never changes your saved choice.")
    +devReq(r,"cinema_sharing","listener","Private sharing listener","A separate TLS listener serves only scoped peer requests inside this process or container. Listening here does not prove the host private network path is configured.")
    +devReq(r,"cinema_sharing","tls","Node certificate and pin","Keep the node key and verify the invitation pin through your trusted channel.")
    +devReq(r,"cinema_sharing","endpoints","Configured private Sharing endpoints","Cinema discovers this host’s private addresses and certificate automatically. Review them under Advanced: this server's addresses and certificate in Settings → Sharing. Saved endpoints do not prove connectivity.")
    +devReq(r,"cinema_sharing","network","Tailscale reachability and access policy","Native managed installations configure the private connection automatically. Docker uses its installed host component. The Tailscale card above reports sign-in, permission and setup problems. Pairing still verifies the other Cinema and its access policy.");
}
function sharingTroubleshootingHTML(s){
  const busy=!!s.everything?.busy;
  const rows=s.everything?.rows?.length?`<ul class="sharing-checks sx-checks">${s.everything.rows.join("")}</ul>`:"";
  const help=(q,a)=>`<details class="setdetails" data-keep="help-${esc(q.slice(0,24))}"><summary>${esc(q)}</summary><div class="setdetails-body"><p>${a}</p></div></details>`;
  return sharingCard(sharingCardHead("Troubleshooting","Start here when a share isn't working.",sharingButton(busy?"Checking…":"Check everything now","sharingCheckEverything()",busy,"primary sm")+sharingButton("Copy diagnostics","sharingCopyDiagnostics()"))+rows+(s.diagnosticsNotice?`<p role="status" class="hint">${esc(s.diagnosticsNotice)}</p>`:"")
    +help("Someone can't see the libraries I shared","Check that the share is listed under Libraries you are sharing with the libraries you expect. On their Cinema, an administrator chooses Viewers on the share and ticks who may watch each library. Whoever accepted the invitation is normally ticked already, except for libraries you added later. If their page says the share isn't reachable, both Cinemas need Tailscale connected.")
    +help("A library shared with me says “Not reachable”","Choose Check now on the row; the reason appears beside it. Usually the other Cinema is off or its Tailscale is disconnected. It comes back by itself once their Cinema reconnects.")
    +help("An invitation won't import","Invitations expire after a few days and work once. Ask for a new one. If the invitation includes a Tailscale share, accept it while signed in to the Tailscale account this server uses, then try again.")
    +`<details class="setdetails" data-keep="ts-addresses"${s.editor?.mode==="manifest"?" open":""}><summary>Advanced: this server's addresses and certificate</summary><div class="setdetails-body">${sharingAddressesHTML(s)}</div></details>`
    +`<details class="setdetails" data-keep="ts-technical"><summary>Advanced: technical status and readiness checks</summary><div class="setdetails-body">${sharingReadinessHTML(s)}${sharingRecoveryHTML(s.status)}</div></details>`,"sharing-troubleshooting");
}
// The page owns one snapshot per share. Never refresh the generation beneath a draft.
function sharingLimitsPath(key){
  if(key==="defaults")return "/sharing/limits";
  const [kind,id,...rest]=key.split("/");
  if(rest.length||!["exports","imports"].includes(kind))throw new Error("Invalid share");
  return "/sharing/"+kind+"/"+sharingUUID(id)+"/limits";
}
async function sharingLoadLimits(s){
  if(!s.limitRows)s.limitRows=new Map();
  const rows=s.limitRows;
  const current=()=>SHARING_MANAGEMENT===s&&sharingCurrent(s.capture)&&s.limitRows===rows;
  if(!rows.has("defaults")){
    rows.set("defaults",undefined);
    try{
      const defaults=await sharingRequest("/sharing/limits",{capture:s.capture});
      if(!current())return;
      if(!defaults?.source_default||!defaults.receiver_default)throw new Error("Missing defaults");
      rows.set("defaults",defaults);
    }catch{
      if(current()){rows.set("defaults",null);sharingPaint();}
      return;
    }
    sharingPaint();
  }
  if(!rows.get("defaults"))return;
  const active=new Set([
    ...s.imports.filter(r=>r.import.state==="active").map(r=>"imports/"+sharingUUID(r.import.id)),
    ...s.exports.filter(r=>r.grant.state==="active").map(r=>"exports/"+sharingUUID(r.grant.id))
  ]);
  // Keep the generation backing an editor. Only newly active rows need a read.
  for(const key of rows.keys()){
    if(key!=="defaults"&&!active.has(key)&&key!==s.editor?.key)rows.delete(key);
  }
  const pending=[...active].filter(key=>!rows.has(key));
  if(!pending.length)return;
  for(const key of pending)rows.set(key,undefined);
  let next=0;
  await Promise.all(Array.from({length:Math.min(4,pending.length)},async()=>{
    while(current()&&next<pending.length){
      const key=pending[next++];
      let data=null;
      try{
        data=await sharingRequest(sharingLimitsPath(key),{capture:s.capture});
        if(!data?.effective||typeof data.generation!=="bigint")data=null;
      }catch{/* Other shares remain editable. */}
      if(!current())return;
      if(rows.has(key))rows.set(key,data);
    }
  }));
  if(current())sharingPaint();
}
function sharingLimitLabel(key,v){
  if(v==null)return "No limit";
  if(key==="max_height")return Number(v)===2160?"4K":Number(v)+"p";
  if(key==="max_bitrate_kbps")return Number(v)/1000+" Mb/s";
  if(key==="when_over_limit")return v==="convert"?"convert":"Don't offer";
  return String(v);
}
function sharingLimitFields(values,source,defaults=null){
  const field=(key,label,options)=>{
    const current=values[key];
    const choices=[...options];
    if(current!=null&&!choices.some(v=>String(v)===String(current)))choices.push(current);
    const option=(v,name)=>`<option value="${esc(String(v??""))}"${String(v??"")===String(current??"")?" selected":""}>${esc(name)}</option>`;
    const inherit=defaults?"Use my default ("+sharingLimitLabel(key,defaults[key])+")":"No limit";
    return `<label>${label}<select name="${key}">${option(null,inherit)}${choices.map(v=>option(v,sharingLimitLabel(key,v))).join("")}</select></label>`;
  };
  const toggle=(key,label,hint="")=>{
    const checked=values[key]??defaults?.[key]??true;
    return `<button type="button" role="switch" aria-checked="${checked}" data-limit="${key}" data-inherited="${values[key]==null}" class="sx-switch${checked?" on":""}" onclick="sharingLimitSwitch(this)"><i></i><span>${label}${hint?`<small>${hint}</small>`:""}</span></button>`;
  };
  const fields=field("max_height","Maximum resolution",[2160,1440,1080,720,480])+
    field("max_bitrate_kbps","Maximum bitrate",[120000,80000,60000,40000,25000,20000,12000,8000,4000,2000])+
    (source?field("max_streams",defaults?"Streams at once":"Streams at once, per share",[1,2,3,4]):"")+
    (defaults&&source?field("when_over_limit","Over-limit titles",["convert","dont_offer"]):"");
  const policy=source&&!defaults?`<div class="sub">When a title is over these limits</div>${sharingLimitChoices("when_over_limit",values.when_over_limit!=="dont_offer","convert","Convert it on this server","dont_offer","Don't offer it")}`:"";
  return `<div class="sx-limit-fields">${fields}</div>`+
    toggle("allow_hdr","Allow HDR",source&&!defaults?"Off sends SDR, tone-mapped on this server.":"")+
    toggle("allow_dolby_vision","Allow Dolby Vision",source&&!defaults?"Off sends the HDR10 layer when a file has one.":"")+
    toggle("allow_dv_processing","Allow Dolby Vision processing",defaults?"":source?"FEL and display-targeted upgrades. Uses this server's GPU for each viewer.":"Only when the sharer also allows it.")+policy;
}
function sharingLimitChoices(key,first,a,labelA,b,labelB){
  const choice=(v,label,on)=>`<label class="sx-radio${on?" on":""}"><input type="radio" name="${key}" value="${v}"${on?" checked":""} onchange="sharingLimitChoice(this)"><i></i>${label}</label>`;
  return `<div class="sx-radios">${choice(a,labelA,first)}${choice(b,labelB,!first)}</div>`;
}
function sharingLimitSwitch(button){
  const on=button.getAttribute("aria-checked")!=="true";
  button.setAttribute("aria-checked",String(on));
  button.classList.toggle("on",on);
  button.dataset.inherited="false";
  sharingRememberLimits(button.form);
}
function sharingLimitChoice(input){
  for(const radio of input.closest(".sx-radios").children)radio.classList.toggle("on",radio.contains(input));
  const fields=input.form.querySelector("[data-share-fields]");
  if(fields)fields.hidden=input.value==="default";
}
function sharingLimitValues(panel){
  const limits={};
  for(const field of panel.querySelectorAll("select, input:checked")){
    if(!field.value)continue;
    limits[field.name]=field.name==="when_over_limit"?field.value:BigInt(field.value);
  }
  for(const button of panel.querySelectorAll("[data-limit]")){
    if(button.dataset.inherited!=="true")limits[button.dataset.limit]=button.getAttribute("aria-checked")==="true";
  }
  return limits;
}
function sharingLimitsCard(s){
  const defaults=s.defaultDraft||s.limitRows?.get("defaults");
  const head=sharingCardHead("Playback limits","Optional. Shared titles travel over the internet, so a limit can keep playback smooth. Each share can have its own.");
  if(!defaults)return sharingCard(head+(s.limitRows?.has("defaults")?'Limits unavailable. '+sharingButton("Reload","sharingRetryLimits()",s.busy):"Loading limits…"),"sharing-limits");
  const panels=["source_default","receiver_default"].map(key=>{
    const source=key==="source_default";
    return `<fieldset class="sx-panel" data-default="${key}"><h3>${source?"When others watch your libraries":"When this server watches shared libraries"}</h3>
      ${sharingLimitFields(defaults[key],source)}
      ${source?'<p class="sx-limit-note warn">Converting 4K HDR needs a hardware encoder.'+(s.hardwareEncoder===false?' This server has none, so converted 4K HDR titles will play as 1080p.':'')+'</p>':'<p class="sx-limit-note">Applies to everyone on this server. Each person can still pick a lower Quality on their own device. The other Cinema’s limits apply as well; the stricter one wins.</p>'}</fieldset>`;
  }).join("");
  return sharingCard(head+`<form onchange="sharingRememberLimits(this)" onsubmit="sharingSaveLimits(event,'defaults')"><div class="sx-limit-pair">${panels}</div><div class="sx-panelfoot"><button class="sm"${s.busy||s.editor?" disabled":""}>Save limits</button></div></form>`,"sharing-limits");
}
function sharingRetryLimits(){
  const s=SHARING_MANAGEMENT;
  if(!s||s.busy||s.editor||!sharingCurrent(s.capture))return;
  s.limitRows=null;
  void sharingLoadLimits(s);
}
function sharingLinkText(link){
  if(!link?.down_kbps)return "Not measured yet. It is measured the first time something plays.";
  const minutes=Math.floor(Number(link.age_ms)/60000);
  const age=minutes<1?"just now":minutes+" minute"+(minutes===1?"":"s")+" ago";
  return Number(link.down_kbps)/1000+" Mb/s"+(link.age_ms!=null?", measured "+age:"");
}
function sharingLimitBadges(l){
  if(!l||l==="unknown")return "Limits cannot be listed";
  const badge=(label,cls)=>`<span class="vbadge ${cls}">${esc(label)}</span>`;
  if(!l.max_streams&&!l.max_height&&!l.max_bitrate_kbps&&l.allow_hdr==null&&l.allow_dolby_vision==null&&l.allow_dv_processing==null)return "No limits";
  return (l.max_height?badge("Up to "+sharingLimitLabel("max_height",l.max_height),"res"):"")+
    (l.max_bitrate_kbps?badge(sharingLimitLabel("max_bitrate_kbps",l.max_bitrate_kbps),"codec"):"")+
    (l.allow_hdr==null?"":badge("HDR",l.allow_hdr?"hdr":"off"))+
    (l.allow_dolby_vision==null?"":badge("DV",l.allow_dolby_vision?"dv":"off"))+
    (l.allow_dv_processing==null?"":badge("DV processing",l.allow_dv_processing?"enh":"off"))+
    (l.max_streams?badge(String(l.max_streams)+(Number(l.max_streams)===1?" stream":" streams"),"codec"):"");
}
function sharingLimitsRow(s,key,name){
  const data=s.limitRows?.get(key);
  if(data===undefined)return "";
  if(!data)return '<div class="sx-limits">Limits unavailable. '+sharingButton("Reload","sharingRetryLimits()",s.busy)+'</div>';
  const source=key.startsWith("exports/");
  const defaults=s.limitRows.get("defaults")[source?"source_default":"receiver_default"];
  const line=(who,value)=>`<div class="sx-limits">${who?`<b>${who}</b>`:""}<div class="sx-limit-value">${value}</div></div>`;
  const own=data.limits?"Set for this share":"Your default";
  const summary=source?line("",sharingLimitBadges(data.effective)+" "+own):
    line("They allow",data.source_limits==="unknown"?`Not shown. ${esc(name)} is on an older version, so its limits still apply but cannot be listed here.`:sharingLimitBadges(data.source_limits))+(data.source_limits==="unknown"?"":
    line("Link",sharingLinkText(data.link))+
    line("Your limits",sharingLimitBadges(data.effective)+" "+own));
  if(s.editor?.mode!=="limits"||s.editor.key!==key)return summary;
  const e=s.editor;
  return summary+`<form class="sx-panel" data-limits onchange="sharingRememberLimits(this)" onsubmit="sharingSaveLimits(event,'${key}')"><h3>Limits for ${esc(name)}</h3>
    ${sharingLimitChoices("scope",!e.draft,"default","Use my default","custom","Set for this share")}
    <div data-share-fields${e.draft?"":" hidden"}>${sharingLimitFields(e.draft||{},source,defaults)}</div>
    <p class="sx-limit-note">${data.link?.down_kbps?"Recent link to "+esc(name)+": "+sharingLinkText(data.link)+". ":""}Applies from the next title started.</p>
    ${e.error?`<p role="alert" class="sx-alert">${esc(e.error)}</p>`:""}
    <div class="sx-panelfoot">${e.ready?`<button class="sm"${s.busy?" disabled":""}>Save limits</button>`:sharingButton("Reload","sharingReloadLimits()",s.busy)}
    ${sharingButton("Cancel","sharingCloseEditor()",s.busy)}</div></form>`;
}
function sharingLimitsButton(s,key){
  if(!s.limitRows?.get(key))return "";
  return sharingButton("Limits",`sharingOpenLimits('${key}')`,s.busy,s.editor?.key===key?"sm":"ghost sm");
}
function sharingOpenLimits(key){
  const s=SHARING_MANAGEMENT,data=s?.limitRows?.get(key);
  if(!data||s.busy||!sharingCurrent(s.capture))return;
  sharingStopConnection();sharingQRStop();s.confirm=null;s.revision++;
  s.editor={mode:"limits",key,generation:data.generation,draft:data.limits,ready:true,revision:0};
  sharingPaint();
}
async function sharingReloadLimits(){
  await sharingWork(async(s,e)=>{
    const data=await sharingRequest(sharingLimitsPath(e.key),{capture:s.requestCapture});
    if(!sharingCurrent(s.requestCapture))return;
    if(!data?.effective||typeof data.generation!=="bigint")throw new Error("Could not reload these limits.");
    s.limitRows.set(e.key,data);
    e.generation=data.generation;e.draft=data.limits;e.error="";e.ready=true;
  });
}
async function sharingSaveLimits(event,key){
  event.preventDefault();
  const form=event.currentTarget,s=SHARING_MANAGEMENT,e=s?.editor;
  if(!s||s.busy||!sharingCurrent(s.capture))return;
  const defaults=key==="defaults";
  if(defaults?e:e?.key!==key||!e.ready)return;
  const body=defaults?sharingDefaultValues(form):
    {generation:e.generation,limits:form.elements.scope.value==="default"?null:sharingLimitValues(form.querySelector("[data-share-fields]"))};
  await sharingWork(async state=>{
    let reply;
    if(!defaults)e.sent=true;
    try{reply=await sharingRequest(sharingLimitsPath(key),{method:"PUT",body,capture:state.requestCapture});}
    catch(error){
      if(error.status===409)throw new Error("Someone else changed this share. Reload its limits before saving again.");
      throw error;
    }
    if(!sharingCurrent(state.requestCapture))return;
    if(!reply||(defaults?(!reply.source_default||!reply.receiver_default):typeof reply.generation!=="bigint"))throw new Error("Reload to confirm the saved limits.");
    state.limitRows.set(key,{...state.limitRows.get(key),...reply});
    if(defaults){state.defaultDraft=null;state.limitRows=null;void sharingLoadLimits(state);}
    else{state.editor=null;state.revision++;}
    state.flash="Playback limits saved.";
  });
}
function sharingDefaultValues(form){
  return Object.fromEntries(Array.from(form.querySelectorAll("[data-default]"),panel=>[panel.dataset.default,sharingLimitValues(panel)]));
}
function sharingRememberLimits(form){
  const s=SHARING_MANAGEMENT;
  if(!s||s.busy||!sharingCurrent(s.capture))return;
  if(!form.elements.scope)s.defaultDraft=sharingDefaultValues(form);
  else if(s.editor?.mode==="limits"){
    s.editor.draft=form.elements.scope.value==="default"?null:sharingLimitValues(form.querySelector("[data-share-fields]"));
    s.editor.revision++;
  }
}

function sharingManagementHTML(){
  const s=SHARING_MANAGEMENT;if(!s)return "";
  if(!s.enabled)return sharingSwitchHTML(s);
  const blocked=!!sharingTailscaleModel(s.status).blocked;
  return sharingSwitchHTML(s)+sharingTailscaleHTML(s)+sharingLimitsCard(s)+(s.flash?`<p role="status" class="sx-toast">${esc(s.flash)}</p>`:"")+(s.error?`<p role="alert" class="sx-alert">${esc(s.error)}</p>`:"")+sharingInvitationsHTML(s,blocked)+sharingImportsHTML(s,blocked)+sharingExportsHTML(s)+sharingLogHTML(s)+sharingTroubleshootingHTML(s);
}
// A local label never changes the Source identity or viewer access: only
// people on this server see it, and the other Cinema keeps its own name.
async function sharingRenameImport(importId,currentName){return sharingRenameShare("import",importId,currentName);}
async function sharingRenameShare(kind,shareId,currentName){
  sharingUUID(shareId);if(!["import","export"].includes(kind))throw new Error("Unsupported share");
  if(typeof currentName!=="string"||new TextEncoder().encode(currentName).length>128)throw new Error("Share name unavailable. Reload before renaming.");
  SHARING_RENAME?.cancel();
  const capture=sharingCapture(),previous=/** @type {HTMLElement|null} */(document.activeElement),dialog=document.createElement("dialog");
  dialog.className="sharing-rename-dialog";dialog.setAttribute("aria-labelledby","sharing-rename-title");
  dialog.innerHTML=`<form><h2 id="sharing-rename-title">Rename share</h2><label for="sharing-rename-name">Name</label><input id="sharing-rename-name" name="name" autocomplete="off" value="${esc(currentName)}" required aria-describedby="sharing-rename-hint"><p id="sharing-rename-hint" class="hint">Use a name your household recognizes. Only people on this server see it; this name is local to your Cinema and the other Cinema keeps its own name.</p><p role="alert" class="sharing-rename-error"></p><div class="sharing-rename-actions"><button type="button" class="ghost">Cancel</button><button type="submit">Save name</button></div></form>`;
  document.body.appendChild(dialog);
  return new Promise(resolve=>{
    const form=dialog.querySelector("form"),input=dialog.querySelector("input"),cancel=/** @type {HTMLButtonElement} */(dialog.querySelector('button[type="button"]')),save=/** @type {HTMLButtonElement} */(dialog.querySelector('button[type="submit"]')),error=dialog.querySelector('[role="alert"]');
    let finished=false,busy=false;
    const finish=value=>{if(finished)return;finished=true;if(SHARING_RENAME?.dialog===dialog)SHARING_RENAME=null;dialog.close();dialog.remove();if(sharingCurrent(capture))previous?.focus?.();resolve(value);};
    SHARING_RENAME={dialog,cancel:()=>finish(null)};
    cancel.addEventListener("click",()=>{if(!busy)finish(null);});
    dialog.addEventListener("cancel",event=>{event.preventDefault();if(!busy)finish(null);});
    form.addEventListener("submit",async event=>{
      event.preventDefault();if(busy||finished)return;
      try{
        const name=sharingFriendlyName(input.value);if(name===currentName){finish(name);return;}
        busy=true;input.disabled=true;cancel.disabled=true;save.disabled=true;save.textContent="Saving…";error.textContent="";
        await sharingMutation("/sharing/"+kind+"s/"+shareId+"/name","PUT",{expected_name:currentName,name},capture);
        if(!finished&&sharingCurrent(capture))finish(name);
      }catch(problem){
        if(finished)return;if(!sharingCurrent(capture)){finish(null);return;}
        error.textContent=problem.status===409?"This share was renamed elsewhere. Close this dialog and reload before renaming it again.":problem.message;
        // An uncertain save is never retried from this dialog.
        if(busy){input.disabled=true;save.disabled=true;}else input.focus();
        cancel.disabled=false;save.textContent="Save name";
      }finally{busy=false;}
    });
    dialog.showModal();input.focus();input.select();
  });
}
async function sharingRenameManaged(kind,index){
  const s=SHARING_MANAGEMENT,row=kind==="export"?s?.exports[index]:s?.imports[index];if(!row||s.busy||!sharingCurrent(s.capture))return;
  const id=kind==="export"?row.grant.id:row.import.id,current=kind==="export"?row.recipient_name:row.import.source_name;
  try{const saved=await sharingRenameShare(kind,id,current);if(saved!==null&&SHARING_MANAGEMENT===s&&sharingCurrent(s.capture)){if(kind==="export")row.recipient_name=saved;else row.import.source_name=saved;sharingPaint();}}
  catch(error){if(SHARING_MANAGEMENT===s&&sharingCurrent(s.capture)){s.error=error.message;sharingPaint();}}
}
function sharingDiagnosis(d){
  if(!d||typeof d!=="object"||typeof d.outcome!=="string"||typeof d.summary!=="string"||typeof d.next_step!=="string"||!Array.isArray(d.attempts)||d.attempts.length>8)return null;
  return {connected:d.connected===true,outcome:d.outcome,summary:d.summary,next_step:d.next_step,checked_at_ms:d.checked_at_ms,attempts:d.attempts.filter(a=>a&&typeof a.address==="string"&&typeof a.result==="string").map(a=>({address:a.address,ts_fqdn:typeof a.ts_fqdn==="string"?a.ts_fqdn:"",result:a.result,elapsed_ms:a.elapsed_ms,visible:a.visible}))};
}
function sharingDiagnosisHTML(d){
  if(!d)return "";
  const attempts=d.attempts.map(a=>`<li><code>${esc(a.address)}</code> (${esc(a.ts_fqdn)}): ${esc(a.result.replaceAll("_"," "))}${a.visible===false?" · not in this server's Tailscale network":a.visible===true?" · in this server's Tailscale network":""} · ${esc(String(a.elapsed_ms??""))} ms</li>`).join("");
  return `<div class="sharing-diagnosis sharing-check-${d.connected?"ok":"bad"}" role="status"><p><strong>${esc(d.summary)}</strong></p>${d.next_step?`<p>${esc(d.next_step)}</p>`:""}${attempts?`<details><summary>Technical details${d.checked_at_ms!=null?" · checked "+esc(sharingClock(d.checked_at_ms)):""}</summary><ul>${attempts}</ul></details>`:""}</div>`;
}
function sharingPaint(){
  if(!SHARING_MANAGEMENT||!sharingCurrent(SHARING_MANAGEMENT.capture))return;const node=document.getElementById("sharing-management");
  if(node){
    // Status and list refreshes repaint the page; keep the field being typed in.
    const active=typeof document.activeElement!=="undefined"?/** @type {HTMLInputElement|null} */(document.activeElement):null,focus=active?.id&&node.contains?.(active)?{id:active.id,start:active.selectionStart,end:active.selectionEnd}:null;
    const kept=()=>/** @type {HTMLDetailsElement[]} */([...(node.querySelectorAll?.("details[data-keep]")||[])]);
    const open=new Set(kept().filter(d=>d.open).map(d=>d.dataset.keep));
    node.innerHTML=sharingManagementHTML();
    for(const d of kept())if(open.has(d.dataset.keep))d.open=true;
    if(focus){const again=/** @type {HTMLInputElement|null} */(document.getElementById(focus.id));again?.focus?.();try{if(focus.start!=null){const end=String(again?.value??"").length;again?.setSelectionRange?.(Math.min(focus.start,end),Math.min(focus.end,end));}}catch{}}
  }
  sharingScheduleSetup();sharingScheduleConnection();sharingScheduleRefresh();sharingScheduleFreshness();void sharingLoadNodes();}
function sharingInvalidateObservations(s){
  s.observationGeneration=(s.observationGeneration??0)+1;
  s.setupController?.abort(new Error("Sharing operation superseded this observation"));
}
function sharingPaintObservation(){
  const s=SHARING_MANAGEMENT;if(!s||!sharingCurrent(s.capture))return;
  // An open editor keeps what was typed; the next paint shows the status.
  if(s.editor)return;
  sharingPaint();
}
function sharingScheduleFreshness(){
  const s=SHARING_MANAGEMENT;if(!s||!sharingCurrent(s.capture)||typeof setTimeout!=="function")return;
  if(s.freshnessTimer!=null){clearTimeout(s.freshnessTimer);s.freshnessTimer=null;}
  const checked=s.status?.host_setup?.checked_at_ms;if(checked==null||(s.status?.host_setup?.state!=="ready"&&typeof s.status?.host_setup?.tailscale_online!=="boolean"))return;
  const remaining=30001-(Date.now()-Number(checked));if(!Number.isFinite(remaining)||remaining<=0||remaining>60001)return;
  s.freshnessTimer=setTimeout(()=>{s.freshnessTimer=null;if(SHARING_MANAGEMENT===s&&sharingCurrent(s.capture))sharingPaintObservation();},remaining);
}
function sharingScheduleRefresh(){
  const s=SHARING_MANAGEMENT;
  if(!s||s.editor||s.busy||s.refreshTimer!=null||!sharingCurrent(s.capture)||typeof setTimeout!=="function")return;
  s.refreshTimer=setTimeout(async()=>{
    s.refreshTimer=null;
    if(SHARING_MANAGEMENT!==s||s.editor||s.busy||!sharingCurrent(s.capture))return;
    const capture={...s.capture,work:true,state:s,stateRevision:s.revision,editor:null,observationState:s,observationGeneration:s.observationGeneration??0};
    try{
      const [imports,exports,invitations]=await Promise.all([sharingManagementRead("/sharing/imports",capture),sharingManagementRead("/sharing/exports",capture),sharingManagementRead("/sharing/invitations",capture)]);
      if(sharingCurrent(capture)){
        const ended=sharingEndedNotices(imports,exports);
        const changed=sharingJSONString(s.imports)!==sharingJSONString(imports.imports)||sharingJSONString(s.exports)!==sharingJSONString(exports.exports)||sharingJSONString(s.invitations)!==sharingJSONString(invitations.invitations)||JSON.stringify(s.ended)!==JSON.stringify(ended);
        s.imports=imports.imports;s.exports=exports.exports;s.next=exports.next??null;s.invitations=invitations.invitations;s.ended=ended;
        if(changed){sharingPaint();sharingScheduleBackground(false);}
      }
    }catch(_){/* Keep the last confirmed connections; manual refresh reports errors. */}
    sharingScheduleRefresh();
  },5000);
}
function sharingScheduleSetup(){
  const s=SHARING_MANAGEMENT,phase=s?.status?.host_setup?.state;
  if(!s||!sharingCurrent(s.capture)||s.setupTimer!=null||s.setupInFlight||!phase||typeof setTimeout!=="function")return;
  s.setupTimer=setTimeout(async()=>{
    s.setupTimer=null;if(SHARING_MANAGEMENT!==s||!sharingCurrent(s.capture))return;
    if(!s.busy&&(!s.editor||["invite","network"].includes(s.editor.mode))){
      s.setupInFlight=true;
      const observation={...sharingCapture(),observationState:s,observationGeneration:s.observationGeneration??0},revision=s.revision,editor=s.editor;
      const controller=new AbortController(),capture={...observation,signal:controller.signal};s.setupController=controller;
      const accepts=()=>SHARING_MANAGEMENT===s&&sharingCurrent(observation)&&s.revision===revision&&s.editor===editor;
      let aborted;
      const stopped=new Promise((_,reject)=>{aborted=()=>reject(controller.signal.reason||new Error("Connection check cancelled"));controller.signal.addEventListener("abort",aborted,{once:true});});
      s.setupDeadlineTimer=setTimeout(()=>controller.abort(new Error("Connection check timed out")),10000);
      try{
        const status=await Promise.race([sharingManagementRead("/sharing/status",capture),stopped]);
        if(accepts()&&!controller.signal.aborted){
          s.status=status;
          if(editor){if(Object.hasOwn(status,"address_manifest"))editor.needsEndpoints=status.address_manifest===null;if(editor.mode==="network")editor.networkStatus=status.network_authorization??null;}
          sharingPaintObservation();
        }
      }catch(error){if(accepts()){s.status={...s.status,observation_error:error.message};sharingPaintObservation();}}
      finally{
        controller.signal.removeEventListener("abort",aborted);controller.abort();
        if(s.setupDeadlineTimer!=null){clearTimeout(s.setupDeadlineTimer);s.setupDeadlineTimer=null;}
        if(s.setupController===controller)s.setupController=null;s.setupInFlight=false;
      }
    }
    sharingScheduleSetup();
  },5000);
}
function sharingStopConnection(){const s=SHARING_MANAGEMENT;if(s?.connectionTimer!=null&&typeof clearTimeout==="function")clearTimeout(s.connectionTimer);if(s)s.connectionTimer=null;}
function sharingEdit(key,value){sharingQRStop();const s=SHARING_MANAGEMENT,e=s?.editor;if(!e||e.busy||!sharingCurrent(s.capture))return;e[key]=value;if(key==="text"){sharingStopConnection();e.connection=null;e.connectionVerified=false;e.connectionAttempts=0;e.connectionError="";e.diagnosis=null;e.acceptance=null;e.waitingConnection=false;}e.revision++;}
function sharingCloseEditor(){sharingQRStop();sharingStopConnection();const s=SHARING_MANAGEMENT;if(!s)return;if(s.editor?.returnInvite)return sharingReturnInvitation();s.revision++;s.editor=null;sharingPaint();}
async function sharingCopyInvitation(){
  const s=SHARING_MANAGEMENT,invitation=s?.invitation;if(!invitation||!sharingCurrent(s.capture))return;
  let copied=false;
  try{await navigator.clipboard.writeText(invitation.invitation);copied=true;}catch{}
  if(SHARING_MANAGEMENT!==s||s.invitation!==invitation||!sharingCurrent(s.capture))return;
  if(!copied)s.invitationTextOpen=true;
  s.invitationCopyNotice=copied?"Invitation copied. Paste it into Import invitation on the other Cinema.":"Automatic copy is unavailable. Select the invitation text and copy it using your browser’s Copy command.";
  sharingPaint();
  if(!copied){const input=/** @type {HTMLTextAreaElement|null} */ (document.getElementById("sharing-invitation-text"));input?.focus?.();input?.select?.();}
}
function sharingClearInvitation(){const s=SHARING_MANAGEMENT;if(s){if(s.invitation){sharingQRForget(s.invitation);}s.invitation=null;sharingPaint();}}
async function sharingWork(work,action=""){
  sharingQRStop();
  const s=SHARING_MANAGEMENT;if(!s||s.busy||!sharingCurrent(s.capture))return;
  sharingInvalidateObservations(s);
  const e=s.editor,revision=e?e.revision:s.revision;s.requestCapture={...s.capture,work:true,state:s,stateRevision:s.revision,editor:e,editRevision:e?.revision};s.busy=true;if(e){e.busy=true;e.sent=false;e.action=action;if(action==="save")e.error="";}sharingPaint();
  const accepts=()=>SHARING_MANAGEMENT===s&&s.alive&&sharingCurrent(s.capture)&&(e?s.editor===e&&e.revision===revision:s.revision===revision);
  try{const result=await work(s,e);if(accepts())return result;}
  catch(error){if(accepts()){if(e){e.error=error.message;if(e.sent)e.ready=false;}else s.error=error.message;}}
  finally{
    if(SHARING_MANAGEMENT===s&&s.alive&&sharingCurrent(s.capture)){
      s.busy=false;let focus=null,reload=false;
      if(s.editor===e&&e){
        e.busy=false;
        if(action==="save"&&e.mode==="invite"&&e.saved&&s.invitation){s.editor=null;s.revision++;focus="sharing-invitation-result";}
        // The page reloads itself after a save: the editor closes and the
        // lists are read fresh. Nothing is re-sent.
        else if(action==="save"&&e.saved&&!e.error&&Object.hasOwn(SHARING_SAVED,e.mode)){s.editor=null;s.revision++;s.flash=SHARING_SAVED[e.mode];reload=true;}
        else if(action==="save"&&["manifest","endpoints","invite"].includes(e.mode)&&(e.saved||e.error))focus="sharing-editor-feedback";
      }
      sharingPaint();if(focus)document.getElementById(focus)?.focus?.();
      if(reload)void Promise.resolve().then(sharingReload);
    }
  }
}
const SHARING_SAVED=Object.freeze({approve:"Pairing approved. Whoever accepted it becomes a viewer, and can add others on their own Cinema.",scope:"Libraries saved.",matrix:"Viewers saved. They find it under Libraries.",rotate:"Credential replaced.",endpoints:"Source addresses saved. Connectivity has not been tested.",network:"Tailscale account saved.",disconnect:"Share deleted.",revoke:"Share deleted."});
async function sharingOpen(mode,index=0,draft=null){
  sharingQRStop();sharingStopConnection();
  const s=SHARING_MANAGEMENT;if(!s||s.busy||!sharingCurrent(s.capture))return;
  const row=["scope","approve","revoke"].includes(mode)?s.exports[index]:s.imports[index];
  if(!["invite","import","manifest","network"].includes(mode)&&!row)return;
  s.revision++;s.editor={mode,row,revision:0,ready:false,busy:false,error:"",text:"",name:"",selected:[],libraries:[],matrix:null,endpoints:[],manifestRevision:0n,needsEndpoints:false,olderRecipient:false,addressCount:0,returnInvite:mode==="manifest"?draft:null};
  if(mode==="invite"&&draft){s.editor.selected=[...draft.selected];s.editor.olderRecipient=draft.olderRecipient===true;}
  if(mode==="network"){await sharingWork(async(s,e)=>{e.networkStatus=await sharingReadNetworkAuthorizationBounded(s.requestCapture,s.status?.node_id);e.networkNodeId=e.networkStatus.node_id;s.status={...s.status,network_authorization:e.networkStatus,network_authorization_error:null};e.ready=true;});return;}
  if(["import","repair","approve","rotate","disconnect","revoke","code"].includes(mode)){s.editor.ready=true;sharingPaint();return;}
  await sharingEditorReload();
}
async function sharingEditorReload(){
  await sharingWork(async(s,e)=>{
    e.ready=false;
    if(e.mode==="invite"||e.mode==="scope"){
      const rows=sharingLocalRows(await sharingRequest("/libraries",{capture:s.requestCapture}),"name").filter(r=>["movies","shows"].includes(r.kind));
      e.libraries=rows.map(r=>({library_id:r.id.toString(),name:r.name,outside:false}));
      if(e.mode==="scope"){
        e.row=await sharingFreshExport(e.row.grant.id,s.requestCapture);if(e.row.grant.state!=="active")throw new Error("Export must be active to edit scope");
      }
      e.selected=e.mode==="scope"?[...e.row.library_ids]:[...e.selected];
      if(e.mode==="invite"){const m=await sharingReadManifest(s.requestCapture);e.needsEndpoints=m===null;e.addressCount=m?.endpoints.length??0;}
      const existing=new Set(e.libraries.map(l=>l.library_id));for(const id of e.selected)if(!existing.has(id))e.libraries.push({library_id:id,name:"A library that no longer exists",outside:true});
    }else if(["matrix","endpoints"].includes(e.mode)){
      const all=sharingRows(await sharingRequest("/sharing/imports",{capture:s.requestCapture}),"imports",sharingImport);
      const row=all.imports.find(r=>r.import.id===e.row.import.id);
      if(!row||row.import.source_server_id!==e.row.import.source_server_id||row.import.catalogue_epoch!==e.row.import.catalogue_epoch)throw new Error("Source identity changed");
      e.row=row;
      if(e.mode==="matrix"){
        const base="/sharing/imports/"+sharingUUID(row.import.id);
        const [snapshot,scope,viewers]=await Promise.all([sharingRequest(base+"/assignments",{capture:s.requestCapture}),sharingRequest(base+"/libraries",{capture:s.requestCapture}),sharingRequest("/users",{capture:s.requestCapture})]);
        if(!sharingCurrent(s.requestCapture))throw new Error("Sharing edit changed");e.matrix=sharingMatrix(snapshot,scope,viewers,row);e.library=e.matrix.libraries[0]?.library_id||"";e.search="";
      }else{if(!["claiming","pending","active"].includes(row.import.state))throw new Error("Source is not accepting endpoint edits");e.endpoints=row.import.endpoints.map(sharingEndpoint);}
    }else if(e.mode==="manifest"){
      const m=await sharingReadManifest(s.requestCapture);
      e.manifestRevision=m?.revision??0n;e.endpoints=m?m.endpoints.map(sharingEndpoint):[sharingBlankEndpoint(true)];
    }
    e.error="";e.ready=true;e.saved=false;
  });
}
async function sharingReadManifest(capture){
  try{
    const value=await sharingRequest("/sharing/endpoints",{capture});
    if(!value||!Object.hasOwn(value,"manifest"))throw new Error("Cinema address information is unavailable. Reload before creating an invitation.");
    const m=value.manifest;if(m!==null){sharingInteger(m.revision);sharingEndpoints(m.endpoints);}
    if(SHARING_MANAGEMENT&&sharingCurrent(capture)){SHARING_MANAGEMENT.status={...SHARING_MANAGEMENT.status,address_manifest:m};delete SHARING_MANAGEMENT.status.address_manifest_error;}return m;
  }catch(error){
    if(SHARING_MANAGEMENT&&sharingCurrent(capture)){SHARING_MANAGEMENT.status={...SHARING_MANAGEMENT.status,address_manifest_error:error.message};delete SHARING_MANAGEMENT.status.address_manifest;}
    throw error;
  }
}
async function sharingConfigureAddresses(){
  const s=SHARING_MANAGEMENT,e=s?.editor;if(!e||e.mode!=="invite"||e.busy||s.busy)return;
  await sharingOpen("manifest",0,{selected:[...e.selected],olderRecipient:e.olderRecipient});
}
async function sharingReturnInvitation(){
  const s=SHARING_MANAGEMENT,e=s?.editor;if(!e?.returnInvite||e.busy||s.busy)return;
  await sharingOpen("invite",0,e.returnInvite);
}
function sharingBlankEndpoint(useServingNodePin=false){
  const pin=SHARING_MANAGEMENT?.status?.certificate?.spki_sha256;
  const local=useServingNodePin&&typeof pin==="string"&&/^[0-9a-f]{64}$/.test(pin);
  return {ipv4:"",ipv6:null,ts_fqdn:"",port:32443n,spki_sha256:local?pin:"",pin_from_this_node:local};
}
// Cinemas from before longer address lists refuse an invitation with more than four.
function sharingOffersOlder(e){return e.mode==="invite"&&e.addressCount>4;}
function sharingOlderRecipient(checked){const e=SHARING_MANAGEMENT?.editor;if(!e||e.busy)return;e.olderRecipient=checked===true;e.revision++;}
function sharingSelect(index,checked){const e=SHARING_MANAGEMENT?.editor;if(!e||e.busy)return;const id=e.libraries[index]?.library_id;if(!id)return;const selected=new Set(e.selected);if(checked)selected.add(id);else selected.delete(id);e.selected=[...selected];e.revision++;}
function sharingEndpointDNSParts(row){
  if(row.dns_parts)return {...row.dns_parts};
  const labels=row.ts_fqdn.split(".");
  return {machine_name:labels.length>3?labels.slice(0,-3).join("."):"",tailnet_dns_name:labels.length>=3?labels.slice(-3).join("."):""};
}
function sharingEndpointEdit(index,key,value){
  const e=SHARING_MANAGEMENT?.editor;if(!e||e.busy||!e.endpoints[index])return;
  const row=e.endpoints[index];
  if(key==="machine_name"||key==="tailnet_dns_name"){
    const parts=sharingEndpointDNSParts(row);parts[key]=value;row.dns_parts=parts;
    row.ts_fqdn=parts.machine_name.trim().toLowerCase()+"."+parts.tailnet_dns_name.trim().toLowerCase().replace(/\.$/,"");
    const preview=document.getElementById("sharing-dns-preview-"+index);
    if(preview)preview.textContent=parts.machine_name.trim()&&parts.tailnet_dns_name.trim()?row.ts_fqdn:"Enter both names above";
  }else{row[key]=key==="ipv6"?(value||null):value;if(key==="ts_fqdn")delete row.dns_parts;if(key==="spki_sha256")row.pin_from_this_node=false;}
  e.revision++;
}
function sharingEndpointFieldsHTML(row,index,busy){
  const parts=sharingEndpointDNSParts(row);
  const field=(key,label,hint,placeholder="")=>`<label>${label}<br><span class="hint">${esc(hint)}</span><input value="${esc(String(parts[key]??row[key]??""))}" placeholder="${esc(placeholder)}" autocomplete="off" autocapitalize="none" spellcheck="false" oninput="sharingEndpointEdit(${index},'${key}',this.value)"${busy?" disabled":""}></label>`;
  return `<fieldset><legend>Endpoint ${index+1}</legend><h4>1. Copy these values from Tailscale</h4>`+
    field("ipv4","Tailscale IPv4","Tailscale → Machines → select the serving machine → Tailscale IPv4.","100.64.0.1")+
    field("ipv6","Tailscale IPv6 (optional)","Copy Tailscale IPv6 from the same machine page, or leave blank.")+
    field("machine_name","Machine name","Tailscale → Machines → select the serving machine → Machine name. Copy just the machine name.","cinema")+
    field("tailnet_dns_name","Tailnet DNS name","Tailscale → DNS → Tailnet DNS name. Copy the entire value ending in .ts.net.","tail123abc.ts.net")+
    `<p>Cinema joins the two names automatically: <code>cinema</code> + <code>tail123abc.ts.net</code> → <code>cinema.tail123abc.ts.net</code>.</p><p>Full machine address: <code id="sharing-dns-preview-${index}">${esc(parts.machine_name&&parts.tailnet_dns_name?row.ts_fqdn:"Enter both names above")}</code></p><p class="hint">Enable MagicDNS in Tailscale → DNS to resolve machine names.</p><h4>2. Enter the Cinema connection port</h4>`+
    field("port","Tailscale private port","Normally 32443. Cinema’s host setup configures this private Tailscale port automatically. No router port forwarding is needed. Change it only to match a custom host setup.","32443")+
    `<h4>3. Cinema certificate</h4>`+
    field("spki_sha256","Cinema sharing certificate pin",row.pin_from_this_node?"Filled automatically from the Cinema serving this page. If you are configuring a different serving machine, replace this with the pin from that machine’s Cinema Sharing page.":"On the serving Cinema, open Settings → Sharing → Before connecting Cinemas → Sharing certificate. Copy the 64-character value after public-key pin. Tailscale’s Node key is a different key; removing nodekey: does not make it a Cinema pin.","64 characters from Cinema’s Sharing page")+
    sharingButton("Remove",`sharingEndpointCount(false,${index})`,busy||SHARING_MANAGEMENT.editor.endpoints.length<=1)+`</fieldset>`;
}
function sharingEndpointCount(add,index=0){const e=SHARING_MANAGEMENT?.editor;if(!e||e.busy)return;if(add)e.endpoints.push(sharingBlankEndpoint());if(!add&&e.endpoints.length>1)e.endpoints.splice(index,1);e.revision++;sharingPaint();}
function sharingMatrixEdit(id,checked){const e=SHARING_MANAGEMENT?.editor;if(!e||e.busy||!e.matrix)return;const user=BigInt(id),m=e.matrix;if(!m.viewers.some(v=>v.id===user)||!m.libraries.some(l=>l.library_id===e.library))return;let group=m.groups.find(g=>g.library_id===e.library);if(!group){group={library_id:e.library,user_ids:[]};m.groups.push(group);}const ids=new Set(group.user_ids);if(checked)ids.add(user);else ids.delete(user);const replacement=[...ids];if(replacement.length>256){e.error="A library may have at most 256 viewers";sharingPaint();return;}group.user_ids=replacement;e.revision++;}
function sharingRemoveOutside(){const e=SHARING_MANAGEMENT?.editor;if(!e||e.busy||!e.matrix?.libraries.some(l=>l.library_id===e.library&&l.outside))return;e.matrix.groups=e.matrix.groups.filter(g=>g.library_id!==e.library);e.revision++;sharingPaint();}
function sharingEditorHTML(e){
  const s=SHARING_MANAGEMENT;
  const titles={invite:"Create invitation",import:"Accept invitation",repair:"Use a new invitation",approve:"Approve pairing",scope:"Libraries to share",matrix:"Who can watch",manifest:"This Cinema's addresses",endpoints:"Source addresses",rotate:"Replace credential",disconnect:"Delete share",revoke:"Delete share",code:"Pairing code",network:"Link your Tailscale account"};
  let content="",moves="";
  if(e.mode==="network"&&sharingClustered()&&!s.nodesUnsupported){
    const a=e.networkStatus,from=a?.holder_in_cluster!==false&&typeof a?.holder_node_id==="string"&&a.holder_node_id!==a.node_id?sharingNodeName(s.nodes,a.holder_node_id)||"another server in this cluster":"";
    moves=`<p>The key is saved on the server you are using, and that server then acts for the whole cluster.${from?" Saving it here moves it from "+esc(from)+".":""}</p>`;
  }
  if(e.mode==="code")content=`<p>Enter this code on the Source Cinema to approve this recipient:</p><code>${esc(e.row.pairing_code)}</code>`;
  else if(e.mode==="network")content=`<p>Authorize this Cinema server to create private device invitations. Tailscale requires a user-owned API key; OAuth client keys cannot create these invitations. The key is encrypted on this server and never included in an invitation. A saved key does not confirm current account authorization or this host’s Tailscale connection.</p><p><a href="https://login.tailscale.com/admin/settings/keys" target="_blank" rel="noopener noreferrer">Create a Tailscale user API key</a></p>`+moves+sharingInput("Tailscale API key","text",e.text,"password");
  else if(["import","repair"].includes(e.mode)){
    if(e.saved&&e.result){
      const pending=e.result.import.state==="pending",active=e.result.import.state==="active";
      content=`<p><strong>Invitation imported.</strong> ${active?"Next, assign the libraries to your local users, including yourself.":pending?"Next, send this pairing code to the other owner. They approve it on their Sharing page.":"Cinema saved the connection and is requesting pairing. Return to connections to check its progress."}</p>${pending?`<code class="sx-code">${esc(e.result.pairing_code)}</code>`:""}`;
    }else{
      const form=sharingQRImportHTML(e)+(e.mode==="import"?sharingInput("Share name (optional)","name",e.name)+`<p class="hint">Use a name your household recognizes, such as Alex’s Cinema. Leave blank to use the Source Cinema’s name. You can rename it later; this name stays local to your Cinema.</p>`:"");
      const id=sharingIdentity(s.status),account=id?.login||id?.tailnet;
      // A link Tailscale already accepted works only once, so it is not offered again.
      const shares=e.connection||[],outcome=row=>e.acceptance?.[row.ts_fqdn];
      const links=shares.filter(row=>!SHARING_ACCEPTED.has(outcome(row))&&outcome(row)!=="unexpected_device");
      const accepted=e.waitingConnection?shares.filter(row=>SHARING_ACCEPTED.has(outcome(row))):[];
      const reasons=[...new Set(shares.filter(row=>!accepted.includes(row)).map(row=>sharingAcceptanceReason(e.acceptance?.[row.ts_fqdn])).filter(Boolean))].map(text=>`<p>${esc(text)}</p>`).join("");
      const guidance=accepted.map(row=>`<p>Cinema authorized the Tailscale connection to ${esc(row.ts_fqdn)} with the saved API key. Connecting can take a few seconds.</p>`).join("")+reasons+(!links.length?"":`<p>Open the link below and accept the Tailscale share <strong>while signed in to ${account?"the Tailscale account "+esc(account):"the Tailscale account this Cinema server's host uses"}</strong> — that is the account this Cinema connects with. If your browser is signed in to Tailscale as someone else, for example the person who sent the invitation, sign out of Tailscale first or open the link in a private window. Then return here and keep this page open until the invitation is imported.</p>`);
      content=e.connection?`<section class="sharing-progress"><h4>Connect to ${esc(e.sourceName||"the other Cinema")}</h4>${guidance}`+links.map(row=>`<p><a href="${esc(row.invite_url)}" target="_blank" rel="noopener noreferrer" referrerpolicy="no-referrer">Authorize connection to ${esc(row.ts_fqdn)}</a></p>`).join("")+`<p role="status" aria-live="polite">${e.waitingConnection?"Checking the private connection automatically… ":""}${e.diagnosis?"":esc(e.connectionError||"")}</p>${e.diagnosis?sharingDiagnosisHTML(e.diagnosis):""}<p>No Cinema import is saved until this connection succeeds. Leaving this form cancels the attempt.</p></section><details><summary>Use a different invitation</summary>${form}</details>`:form;
    }
  }
  else if(e.mode==="approve")content=`<p>Compare the importing Cinema's pairing code and type it here. Approval is never automatic.</p>`+sharingInput("Pairing code","text",e.text);
  else if(["invite","scope"].includes(e.mode))content=(e.mode==="invite"?`<p>${e.needsEndpoints?(s.status?.host_setup?"Cinema is discovering this server’s Tailscale addresses and TLS certificate. This updates automatically; your selected libraries are kept.":"Set up this Cinema’s private addresses before creating an invitation. Your library selection is kept while you configure them."):"One Cinema invitation includes private network access for an external recipient. Tailscale device access follows your tailnet policy; Cinema library access still requires pairing approval."}</p>${sharingButton(s.status?.host_setup?"Advanced addresses":"Configure this Cinema’s addresses","sharingConfigureAddresses()",e.busy)}`:"")+e.libraries.map((l,i)=>`<label><input type="checkbox" onchange="sharingSelect(${i},this.checked)"${e.selected.includes(l.library_id)?" checked":""}${e.busy?" disabled":""}> ${esc(l.name)}</label>`).join("")+(sharingOffersOlder(e)?`<label><input type="checkbox" onchange="sharingOlderRecipient(this.checked)"${e.olderRecipient?" checked":""}${e.busy?" disabled":""}> The other Cinema is an older version</label><p class="muted">Older versions refuse an invitation with more than four servers. Check this only if they can’t open the invitation: it then names four of this Cinema’s ${e.addressCount}.</p>`:"");
  else if(e.mode==="matrix"&&e.matrix){
    const m=e.matrix,users=m.viewers.filter(v=>v.username.toLowerCase().includes((e.search||"").toLowerCase())||v.id.toString().includes(e.search||""));
    const group=m.groups.find(g=>g.library_id===e.library);
    content=`<p>Choose a library, then check the users on this Cinema who should see it. Include your own user if you want to browse it. Save when finished.</p><label>Shared library<select onchange="sharingEdit('library',this.value);sharingPaint()"${e.busy?" disabled":""}>${m.libraries.map(l=>`<option value="${esc(l.library_id)}"${l.library_id===e.library?" selected":""}>${esc(l.name)}</option>`).join("")}</select></label>`+sharingInput("Find viewers","search",e.search)+sharingButton("Find","sharingPaint()",e.busy)+users.slice(0,100).map(v=>`<label><input type="checkbox" onchange="sharingMatrixEdit('${v.id}',this.checked)"${group?.user_ids.includes(v.id)?" checked":""}${e.busy?" disabled":""}>${esc(v.username)}</label>`).join("")+(users.length>100?`<p>Showing 100 of ${users.length} matching viewers. Refine the search; the complete matrix is retained.</p>`:"")+`<details><summary>Unavailable users and libraries</summary><p>Existing assignments are retained until you explicitly remove them.</p></details>`+(m.libraries.some(l=>l.library_id===e.library&&l.outside)?sharingButton("Remove this outside-scope group","sharingRemoveOutside()",e.busy):"");
  }else if(["manifest","endpoints"].includes(e.mode)){
    content=`<p>${e.mode==="manifest"?"Configure the ingress gateways for this Cinema’s libraries. Cluster members share this address list; each gateway keeps its own certificate and Tailscale connection.":"Use the details of the other Cinema providing the libraries."} The addresses come from Tailscale. ${e.mode==="manifest"?"Cinema fills in this serving node’s certificate pin for its first endpoint when available.":"Use the certificate pin from the Cinema providing the libraries."} Saving addresses does not check connectivity or configure Tailscale.</p>`+e.endpoints.map((row,i)=>sharingEndpointFieldsHTML(row,i,e.busy||e.saved)).join("")+sharingButton("Add endpoint","sharingEndpointCount(true)",e.busy||e.saved)+`<p>Saving trusts the Cinema certificate pins entered above. Check that they match the serving Cinema’s Sharing page.</p>`;
  }else if(["rotate","disconnect","revoke"].includes(e.mode))content=`<p>${e.mode==="rotate"?"Replace this Source credential?":e.mode==="disconnect"?"Disconnect this Source and stop using its shared libraries?":"Revoke this recipient's library access?"}</p>`;
  const addresses=["manifest","endpoints"].includes(e.mode),inviting=e.mode==="invite",feedbackAtEnd=addresses||inviting,saving=e.busy&&e.action==="save";
  const error=e.error?`<p role="alert">${addresses&&!e.saved?(e.sent?"Save not confirmed. ":"Addresses not saved. "):inviting?(e.sent?"Invitation creation not confirmed. ":"Invitation not created. "):""}${esc(e.error)}</p>`:"";
  const status=e.saved?(addresses?"Addresses saved. Connectivity has not been tested.":["import","repair"].includes(e.mode)?"Import saved.":e.mode==="approve"?"Pairing approved. Whoever accepted it becomes a viewer within a few seconds, and can add others on their Cinema.":e.mode==="matrix"?"Viewer assignments saved. Open Libraries to browse.":"Saved."):saving?(inviting?"Creating invitation…":["import","repair"].includes(e.mode)?"Checking connection and importing invitation…":"Saving…"):e.waitingConnection?"Waiting for the private connection. The invitation has not been imported yet.":"";
  const feedback=`<div id="sharing-editor-feedback" tabindex="-1">${error}<p role="status" aria-live="polite">${esc(status)}</p></div>`;
  const importing=["import","repair"].includes(e.mode);
  const saveLabel=addresses?(e.saved?"Saved":saving?"Saving…":"Save"):inviting?(saving?"Creating…":"Create invitation"):e.mode==="approve"?"Approve pairing":importing?(e.waitingConnection?"Waiting for connection…":e.connection?"Try connection again":"Import invitation"):"Save";
  return `<h3>${esc(titles[e.mode]||"Sharing")}</h3>${feedbackAtEnd?"":feedback}${content}${feedbackAtEnd?feedback:""}<div class="sx-panelfoot">${e.mode!=="code"&&!(importing&&e.saved)?sharingButton(saveLabel,"sharingSave()",e.busy||!e.ready||e.saved||e.waitingConnection||(e.mode==="invite"&&e.needsEndpoints),"primary sm"):""}${sharingButton(e.returnInvite?"Return to invitation":e.saved?"Done":"Cancel","sharingCloseEditor()",e.busy)}${addresses&&e.saved?sharingButton("Edit addresses","sharingEditorReload()",e.busy):""}${e.mode==="invite"?'<span class="muted">They still can\'t see anything until you approve their pairing code.</span>':""}</div>`;
}
async function sharingMutation(path,method,body,capture,key="updated"){const reply=await sharingRequest(path,{method,body,capture});if(reply?.[key]!==true)throw new Error("Sharing update did not return a confirmed result");return reply;}
async function sharingSave(){
  if(!SHARING_MANAGEMENT?.editor)return;
  await sharingWork(async(s,e)=>{
    if(!e.ready||e.saved)throw new Error("Reload current data before saving");
    const c=s.requestCapture,mode=e.mode;
    if(mode==="invite"){
      sharingIds(e.selected);if(!e.selected.length)throw new Error("Select at least one library");
      const manifest=await sharingReadManifest(c);e.needsEndpoints=manifest===null;e.addressCount=manifest?.endpoints.length??0;
      if(e.needsEndpoints)throw new Error("Set up this Cinema’s private addresses, then return to this invitation. Your selected libraries are kept.");
      let r;try{r=await sharingRequest("/sharing/invitations",{method:"POST",body:{library_ids:e.selected,ttl_seconds:86400n,...(sharingOffersOlder(e)&&e.olderRecipient?{older_recipient:true}:{})},capture:c});}
      catch(error){if(error.code==="sharing_network_holder_unreachable")throw new Error(sharingKeeperUnreachable("no invitation was created"));if(error.code==="sharing_network_authorization_required"){throw new Error("Connect your Tailscale account in Private network, then create the invitation.");}if(error.status===409&&error.code==="sharing_endpoints_unavailable"){e.needsEndpoints=true;throw new Error("This Cinema’s addresses are no longer configured. Configure them, then return to this invitation. Your selected libraries are kept.");}throw error;}
      sharingUUID(r.id);sharingInvitation(r.invitation);s.invitation=r;s.invitationCopyNotice="";s.invitationTextOpen=false;try{s.invitations=sharingInvitations(await sharingRequest("/sharing/invitations",{capture:c})).invitations;}catch(_){/* The next refresh lists it. */}
    }else if(mode==="network"){
      if(!e.networkNodeId||s.status?.node_id!==e.networkNodeId)throw new Error("The serving node changed. Refresh connections and reopen Tailscale account setup before saving.");
      const token=e.text;e.text="";
      const r=await sharingRequest("/sharing/network-authorization",{method:"PUT",body:{token},capture:c});
      if(r.configured!==true)throw new Error("Tailscale authorization was not confirmed");
      e.saved=true;
      e.networkStatus=null;
      s.status={...s.status,network_authorization:null,network_authorization_error:null};
      sharingPaint();
      try{
        e.networkStatus=await sharingReadNetworkAuthorizationBounded(c,e.networkNodeId);
        s.status={...s.status,network_authorization:e.networkStatus,network_authorization_error:null};
      }catch(error){
        if(!sharingCurrent(c))throw error;
        s.status={...s.status,network_authorization:null,network_authorization_error:error.message};
        throw new Error("The API key was saved, but its saved status could not be refreshed. Refresh connections to check it; the save was not repeated.");
      }
      if(!e.networkStatus.configured)throw new Error("The save was confirmed, but no API key is available on this node. Refresh connections to check which node is serving this page.");
    }else if(mode==="import"||mode==="repair"){
      if(e.text.startsWith("cinema-connect-v1:")&&!e.connectionVerified){
        const r=await sharingRequest("/sharing/connection",{method:"POST",body:{invitation:sharingInvitation(e.text),probe:true,...(mode==="import"?{accept:true}:{})},capture:c});
        e.connection=sharingNetworkRows(r.network);e.acceptance=sharingAcceptance(r.acceptance,e.connection);e.sourceName=typeof r.name==="string"?r.name:"";
        e.connectionError=sharingConnectionMessage(r.connection_error);e.diagnosis=sharingDiagnosis(r.diagnosis);e.connectionAttempts=0;
        if(r.connected!==true){e.waitingConnection=true;return;}
        e.connectionVerified=true;
      }
      e.waitingConnection=false;
      const path=mode==="import"?"/sharing/imports":"/sharing/imports/"+sharingUUID(e.row.import.id)+"/re-pair";
      const body={invitation:sharingInvitation(e.text)};if(mode==="import"){const name=sharingFriendlyName(e.name||"",true);if(name)body.name=name;}if(mode==="repair")body.expected_lifecycle_generation=sharingInteger(e.row.import.lifecycle_generation);
      const r=sharingImport(await sharingRequest(path,{method:"POST",body,capture:c}));
      if(mode==="repair"&&(r.import.id!==e.row.import.id||r.import.source_server_id!==e.row.import.source_server_id||r.import.catalogue_epoch!==e.row.import.catalogue_epoch))throw new Error("Source identity changed");
      s.imports=[...s.imports.filter(v=>v.import.id!==r.import.id),r];e.result=r;e.text="";
    }else if(mode==="approve"){
      const r=e.row;sharingExport(r);if(sharingCode(e.text)!==r.pairing_code)throw new Error("Pairing code does not match");
      await sharingMutation("/sharing/exports/"+r.grant.id+"/approve","POST",{expected_mutation_generation:r.grant.mutation_generation,pairing_code:e.text},c);e.text="";
      e.saved=true;
      // Do not reuse the pre-mutation generation; refresh supplies confirmed state.
      try{s.exports=(await sharingManagementRead("/sharing/exports",c)).exports;}
      catch(_){throw new Error("Pairing was approved, but the connection list could not be refreshed. Refresh connections to check it; approval was not retried.");}
    }else if(mode==="scope"){
      sharingIds(e.selected);await sharingMutation("/sharing/exports/"+sharingUUID(e.row.grant.id)+"/libraries","PUT",{expected_mutation_generation:sharingInteger(e.row.grant.mutation_generation),library_ids:e.selected},c);
    }else if(mode==="matrix"){
      const m=e.matrix;sharingBoundSnapshot(m.snapshot,e.row);sharingAssignments(m.groups);
      await sharingMutation("/sharing/imports/"+sharingUUID(e.row.import.id)+"/assignments","PUT",{expected_assignment_generation:sharingInteger(m.snapshot.expected_assignment_generation),assignments:m.groups},c);
    }else if(mode==="manifest"||mode==="endpoints"){
      e.error="";
      for(const row of e.endpoints){
        if(!row.dns_parts)continue;
        const machine=row.dns_parts.machine_name.trim().toLowerCase(),tailnet=row.dns_parts.tailnet_dns_name.trim().toLowerCase().replace(/\.$/,"");
        if(!/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(machine))throw new Error("Copy just the Machine name from Tailscale → Machines, such as cinema. Put the tailnet name in the separate Tailnet DNS name field.");
        if(!/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.ts\.net$/.test(tailnet))throw new Error("Copy the Tailnet DNS name from Tailscale → DNS, such as tail123abc.ts.net. Cinema adds the machine name automatically.");
      }
      const rows=e.endpoints.map(r=>{let port=r.port;if(typeof port==="string"){if(!/^[1-9][0-9]{0,4}$/.test(port))throw new Error("Use a canonical port");port=BigInt(port);}return sharingEndpoint({...r,port});});sharingEndpoints(rows);
      const expected=mode==="manifest"?sharingInteger(e.manifestRevision,0n):sharingInteger(e.row.import.endpoint_generation);if(expected===9223372036854775807n)throw new Error("Endpoint generation is exhausted");
      await sharingMutation(mode==="manifest"?"/sharing/endpoints":"/sharing/imports/"+sharingUUID(e.row.import.id)+"/endpoints","PUT",mode==="manifest"?{expected_revision:expected,endpoints:rows}:{expected_endpoint_generation:expected,endpoints:rows,confirm_new_pins:true},c);
      if(mode==="manifest"){
        e.saved=true; // The PUT is confirmed, even when its follow-up read fails.
        try{await sharingReadManifest(c);}catch(error){throw new Error("Addresses were saved, but current address information could not be refreshed. Reload to check it; no save was retried.");}
      }
    }else if(mode==="rotate"){
      const r=sharingImport(await sharingRequest("/sharing/imports/"+sharingUUID(e.row.import.id)+"/rotate",{method:"POST",body:{},capture:c}));if(r.import.id!==e.row.import.id||r.import.source_server_id!==e.row.import.source_server_id||r.import.catalogue_epoch!==e.row.import.catalogue_epoch)throw new Error("Source identity changed");s.imports=s.imports.map(v=>v.import.id===r.import.id?r:v);
    }else if(mode==="disconnect"||mode==="revoke"){
      await sharingMutation(mode==="disconnect"?"/sharing/imports/"+sharingUUID(e.row.import.id):"/sharing/exports/"+sharingUUID(e.row.grant.id),"DELETE",null,c,mode==="disconnect"?"disabled":"revoked");
    }else throw new Error("Unsupported Sharing edit");
    e.saved=true;
  },"save");
}
async function sharingReload(){await sharingWork(async(s)=>{
  s.nodesAt=0;s.limitRows=null;
  const [,status]=await Promise.all([sharingRefreshLists(s,s.requestCapture),sharingManagementRead("/sharing/status",s.requestCapture)]);
  if(!sharingCurrent(s.requestCapture))throw new Error("Sharing edit changed");s.status=status;s.error="";s.details=Object.create(null);
});sharingScheduleBackground(false);}
async function sharingRemoveOwnNode(){
  const kept=SHARING_MANAGEMENT?.status?.host_setup?.own_node_kept===true;
  if(typeof confirm==="function"&&!confirm(kept?"Remove Cinema's own Tailscale device from your tailnet? Sharing keeps using this computer's Tailscale.":"Remove Cinema's Tailscale device from your tailnet? People you share with lose the connection until you turn sharing on again, which adds a new device."))return;
  await sharingWork(async(s)=>{const reply=await sharingRequest("/sharing/own-node",{method:"DELETE",capture:s.requestCapture});if(typeof reply?.device_removed!=="boolean")throw new Error("Removal did not return a confirmed result");s.flash=reply.device_removed?"Cinema's Tailscale device was removed.":"Cinema forgot its Tailscale sign-in. No API key is saved, so remove the device in the Tailscale admin console too.";});
}
async function sharingCancelInvitation(){await sharingWork(async(s)=>{if(!s.invitation)throw new Error("No current invitation");await sharingMutation("/sharing/invitations/"+sharingUUID(s.invitation.id),"DELETE",null,s.requestCapture,"cancelled");sharingQRForget(s.invitation);s.invitation=null;try{await sharingRefreshLists(s,s.requestCapture);}catch(_){/* The next refresh shows it. */}});}

async function sharingFreshExport(id,capture){
  sharingUUID(id);let next=null,seen=new Set();
  for(let page=0;page<128;page++){
    const reply=sharingRows(await sharingRequest("/sharing/exports"+(next?"?after="+sharingUUID(next):""),{capture}),"exports",sharingExport);
    for(const row of reply.exports){if(seen.has(row.grant.id))throw new Error("Repeated export page");seen.add(row.grant.id);if(row.grant.id===id)return row;}
    if(reply.next==null)break;if(sharingUUID(reply.next)===next)throw new Error("Export cursor did not advance");next=reply.next;
  }
  throw new Error("Export no longer available. Reload Sharing.");
}

function sharingNetworkRows(rows){
  if(!Array.isArray(rows))throw new Error("Invalid private connection response");
  const names=new Set(),urls=new Set();
  for(const row of rows){
    if(!row||typeof row.ts_fqdn!=="string"||!/^([a-z0-9-]+\.){2,}ts\.net$/.test(row.ts_fqdn)||typeof row.invite_url!=="string"||!/^https:\/\/login\.tailscale\.com\/admin\/invite\/[A-Za-z0-9_-]{1,256}$/.test(row.invite_url)||names.has(row.ts_fqdn)||urls.has(row.invite_url))throw new Error("Invalid private connection response");
    names.add(row.ts_fqdn);urls.add(row.invite_url);
  }
  return rows;
}
const SHARING_ACCEPTED=new Set(["accepted","already_shared"]);
const SHARING_ACCEPTANCE_REASONS={
  already_shared:"This Tailscale share was already accepted, but the other Cinema still does not answer. Check that it is running. If another person in your tailnet accepted the share, ask for a fresh invitation.",
  accepted:"Cinema authorized this Tailscale connection, but the other Cinema still does not answer. Check that it is running with sharing turned on.",
  no_key:"No Tailscale API key is saved, so Cinema can't authorize this connection for you.",
  key_refused:"Tailscale refused the saved API key. It may have expired. Replace it under Tailscale account, or use the link.",
  different_account:"The saved API key belongs to a different Tailscale account than the one this Cinema connects with, so Cinema did not use it.",
  account_unconfirmed:"Cinema couldn't confirm that the saved API key and this Cinema's Tailscale device belong to the same user, so it did not use the key.",
  not_connected:"This Cinema isn't connected to Tailscale yet, so it can't authorize the connection.",
  refused:"Tailscale refused this share. It may have expired, been used already, or be meant for someone else. If the link doesn't work either, ask for a fresh invitation.",
  unexpected_device:"The invitation’s link added a different device to your Tailscale network than the one it names. Check with the other owner, and remove that device in Tailscale if you don’t recognize it.",
  holder_unreachable:"The server that keeps your Tailscale API key did not answer, so Cinema couldn't authorize this connection.",
  holder_outdated:"The server that keeps your Tailscale API key runs an older Cinema version. Update it so Cinema can authorize connections for you.",
  rate_limited:"Tailscale or the server that keeps the key is limiting requests. Wait a minute and try again, or use the link.",
  unavailable:"Cinema couldn't reach Tailscale to authorize this connection.",
  outcome_unknown:"Tailscale did not confirm whether it authorized this connection."
};
function sharingAcceptance(rows,network){
  if(rows==null)return null;
  if(!Array.isArray(rows)||rows.length!==network.length||rows.some((row,i)=>row?.ts_fqdn!==network[i].ts_fqdn||typeof row.outcome!=="string"))throw new Error("Invalid private connection response");
  return Object.fromEntries(rows.map(row=>[row.ts_fqdn,row.outcome]));
}
function sharingAcceptanceReason(outcome){return outcome?(Object.hasOwn(SHARING_ACCEPTANCE_REASONS,outcome)?SHARING_ACCEPTANCE_REASONS[outcome]:"Cinema couldn't authorize this connection for you."):"";}
function sharingConnectionMessage(code){
  const messages={
    sharing_peer_unavailable:"The other Cinema’s sharing listener is not reachable. Tailscale authorization alone does not verify it. Check Connection setup on both Cinema servers; the private listener and forwarding must be configured.",
    sharing_identity_mismatch:"The address reached a different Cinema identity. Ask the owner to check its sharing addresses and send a fresh invitation.",
    sharing_protocol_unsupported:"These Cinema versions cannot pair. Update both servers before trying again.",
    sharing_peer_auth_failed:"The other Cinema refused verification. Ask its owner to check the sharing setup and send a fresh invitation.",
    sharing_invalid_peer_response:"The address did not return a valid Cinema sharing response. Ask the owner to check its private sharing listener."
  };
  return messages[code]||"Waiting to verify the other Cinema. Authorize its Tailscale connection if requested.";
}
function sharingScheduleConnection(){
  const s=SHARING_MANAGEMENT,e=s?.editor;
  if(!s||!e?.waitingConnection||s.busy||s.connectionTimer!=null||!sharingCurrent(s.capture)||typeof setTimeout!=="function")return;
  const revision=e.revision;
  s.connectionTimer=setTimeout(async()=>{
    s.connectionTimer=null;
    if(SHARING_MANAGEMENT!==s||s.editor!==e||e.revision!==revision||!e.waitingConnection||!sharingCurrent(s.capture))return;
    if(!s.busy){
      try{
        const capture={...s.capture,work:true,state:s,stateRevision:s.revision,editor:e,editRevision:revision};
        const r=await sharingRequest("/sharing/connection",{method:"POST",body:{invitation:sharingInvitation(e.text),probe:true},capture});
        if(sharingCurrent(capture)&&r.connected===true){e.waitingConnection=false;e.connectionVerified=true;e.connectionError="";await sharingSave();return;}
        if(sharingCurrent(capture)){
          e.connectionError=sharingConnectionMessage(r.connection_error);e.diagnosis=sharingDiagnosis(r.diagnosis);e.connectionAttempts=(e.connectionAttempts||0)+1;
          if(e.connectionAttempts>=10){e.waitingConnection=false;e.error="Connection not established; the invitation has not been imported. Automatic checks paused. Resolve the setup message below, then choose Try connection again.";}
          sharingPaint();
        }
      }catch(error){if(sharingCurrent(s.capture)&&s.editor===e&&e.revision===revision){e.error=error.message;e.waitingConnection=false;sharingPaint();return;}}
    }
    sharingScheduleConnection();
  },3000);
}