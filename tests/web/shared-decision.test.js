"use strict";
const assert=require("node:assert/strict"),fs=require("node:fs"),vm=require("node:vm"),{test}=require("node:test"),acorn=require("../vendor/acorn.js");
const WEB="crates/plurxd/src/web/";
function fn(file,name){const s=fs.readFileSync(WEB+file,"utf8"),n=acorn.parse(s,{ecmaVersion:"latest"}).body.find(n=>n.type==="FunctionDeclaration"&&n.id.name===name);assert.ok(n);return s.slice(n.start,n.end);}
const ref={import_id:"11111111-1111-4111-8111-111111111111",server_id:"22222222-2222-4222-8222-222222222222",catalogue_epoch:"33333333-3333-4333-8333-333333333333",library_id:"0",item_id:"9223372036854775807"};
const base=`/api/v1/shared/imports/${ref.import_id}/files/${"L".repeat(236)}`,revision="a".repeat(64);
function detail(id="9007199254740993",life="9223372036854775807"){return `{"item":{"source":"shared","reference":${JSON.stringify(ref)}},"lifecycle_generation":${life},"files":[{"file_id":"${id}","revision":"${revision}","file_base":"${base}","reference":{"item":${JSON.stringify(ref)},"file_id":"${id}","revision":"${revision}","lifecycle_generation":${life}}}]}`;}
function wire(id="9007199254740993",life="9223372036854775807"){return `{"file_id":"${id}","reference":{"item":${JSON.stringify(ref)},"file_id":"${id}","revision":"${revision}","lifecycle_generation":${life}},"method":"remux","play_url":"${base}/stream.mp4?audio=4095","delivery":{"mode":"remux","url":"${base}/stream.mp4?audio=4095","sessions_url":"${base}/hls/sessions"},"audio_tracks":[{"index":3,"codec":"aac","channels":6}],"subtitle_tracks":[{"index":1,"protocol":"vtt","format":"subrip"}],"quality_ladder":[{"height":1080,"bitrate":8000000}],"timeline_origin_ms":1234,"delivered_dynamic_range":"sdr","future_exact":9223372036854775807}`;}
function response(text,url,status=200,options={}){const r=new Response(text,{status,headers:options.headers||{}});Object.defineProperty(r,"url",{value:options.url||url});Object.defineProperty(r,"redirected",{value:!!options.redirected});return r;}
function harness(handler=null,diagnosticConsole=console,cryptoApi=undefined,pageOrigin="https://b.test"){const requests=[],ctx=vm.createContext({PlaybackPolicy:require("../../"+WEB+"playback-policy.js"),console:diagnosticConsole,crypto:cryptoApi,URL,URLSearchParams,Uint8Array,TextEncoder,TextDecoder,AbortController,setTimeout,clearTimeout,performance,OBSERVED:[],fetch:async(url,options)=>{requests.push({url,options});return handler?handler(url,options,requests.length):response(options.method==="GET"?detail():wire(),url);},location:{href:pageOrigin+"/#/shared",hash:"#/shared"},navigator:{userAgent:"actual-browser-fixture"}});
 const functions=[['pages/sharing-management.js',['sharingJSON','sharingInteger']],['pages/shared-libraries.js',['sharedCatalogueId','sharedCatalogueUuid','sharedCatalogueLibraryReference','sharedCatalogueReference']],['player/decode-tiers.js',['browserOutputChannels','browserOutputChannelsCached','browserAudioSinks','capsDocument','hdrDisplayPeakCaps','currentCapsDocument']],['core/api.js',['startupRemainingHeaders','diagnosticRouteFor','observeDiagnosticResponse']]].flatMap(([file,names])=>names.map(n=>fn(file,n))).join('\n');
 vm.runInContext(fs.readFileSync(WEB+'core/diagnostics-wire.js','utf8')+'\nfunction observeDiagnosticRequest(domain,kind,facts){OBSERVED.push({domain,kind,...facts});}',ctx);
 vm.runInContext(`let TOKEN="first",API="/api/v1",AUTH_GENERATION=2,PAGE_RENDER_GENERATION=7;
 const SERVER={build:"test",playback_display_aware_auto:false},PLAY_CAPS={vcodec:"h264,hevc,hevc10",acodec:"aac",container:"mp4",maxheight:1080,progressiveHevcSampleEntries:["hvc1"]};
 let BROWSER_OUTPUT_CHANNELS=null;
 function decodeLimits(){return [];}function measuredPresentationTarget(){return null;}
 const PLAYBACK_ID="http-browser-fixture";function vodClientContract(){return {session:{}};}function capsDocumentIsUsable(caps){return caps?.v===2;}
 `+fs.readFileSync(WEB+'core/file-context.js','utf8')+'\n'+functions+'\n'+fn('player/session.js','newRequestId')+'\n'+fn('player/directed-change.js','openSession')+'\n'+fs.readFileSync(WEB+'core/shared-decision.js','utf8')+`\nthis.h={openSession,newRequestId,plexDirectUnavailable:SHARED_DECISION.plexDirectUnavailable,details:SHARED_DECISION.details,decision:SHARED_DECISION.decision,start:SHARED_DECISION.start,progress:SHARED_DECISION.progress,successor:SHARED_DECISION.successor,status:sharedPlaybackStatusMetrics,retire:sharedDecisionRetire,caps:currentCapsDocument,factory:sharedPlaybackFileContextFromDetail,key:playbackFileKey,change(){TOKEN="next";AUTH_GENERATION++;sharedDecisionRetire();},leave(){PAGE_RENDER_GENERATION++;sharedDecisionRetire();},origin(){API="https://other.test/api/v1";},overflow(){PLAY_CAPS.acodec="a".repeat(128*1024);},admin(value){globalThis.ME={is_admin:value};},};`,ctx);return {...ctx.h,requests,observed:()=>JSON.parse(JSON.stringify(ctx.OBSERVED)).map(({duration_ms,...event})=>event)};}
test("actual v2 builder preserves complete engine fields and exact Source identities",async()=>{
 for(const id of ['0','9007199254740993','9223372036854775807']){
  const h=harness((url,o)=>response(o.method==='GET'?detail(id):wire(id),url)),r=await h.details(ref),c=r.files[0].context,d=await h.decision(c,{force:'original',audio:4095,subtitle:-1,audio_offset_ms:-15000});
  assert.equal(c.source_file_id,id);assert.equal(c.lifecycle_generation,9223372036854775807n);assert.equal(d.file_id,id);assert.equal(d.reference.lifecycle_generation,9223372036854775807n);assert.equal(d.future_exact,9223372036854775807n);assert.equal(d.audio_tracks[0].channels,6);assert.equal(d.subtitle_tracks[0].protocol,'vtt');assert.equal(d.quality_ladder[0].height,1080);assert.equal(d.timeline_origin_ms,1234);
  const request=h.requests[1];assert.equal(request.url,'https://b.test'+base+'/decision?force=original&audio=4095&subtitle=-1&audio_offset_ms=-15000');assert.equal(request.options.redirect,'error');assert.equal(request.options.credentials,'omit');assert.equal(request.options.headers.authorization,'Bearer first');assert.deepEqual(JSON.parse(request.options.body).caps,JSON.parse(JSON.stringify(h.caps())));assert.equal(d._capsSnapshot.v,2);assert.ok(!Object.keys(d).includes('_capsSnapshot'));assert.equal(c.session_id,null);
 }
});
test("details require exact full reference lifecycle and236 alias without numeric or Local fallback",async()=>{
 const changes=[s=>s.replace('"lifecycle_generation":9223372036854775807','"lifecycle_generation":"9223372036854775807"'),s=>s.replaceAll('9223372036854775807,"files"','0,"files"'),s=>s.replace("L".repeat(236),"L".repeat(235)),s=>s.replace(base,'/api/v1/files/7'),s=>s.replace('"file_id":"9007199254740993"','"file_id":9007199254740993'),s=>s.replace('"revision":"'+revision+'"','"revision":"'+"b".repeat(64)+'"'),s=>s.replace('"item_id":"9223372036854775807"','"item_id":"1"')];
 for(const change of changes){const h=harness((u)=>response(change(detail()),u));await assert.rejects(h.details(ref));assert.equal(h.requests.length,1);}
 const h=harness(),r=await h.details(ref),untrusted=h.factory(ref,{file_base:base,file_id:'7',revision,reference:{item:ref,file_id:'7',revision,lifecycle_generation:1n}});await assert.rejects(h.decision(untrusted));assert.equal(h.requests.length,1);assert.notEqual(h.key(untrusted),h.key(r.files[0].context));
});
test("closed query grammar refuses before request and context cannot cross account origin or page",async()=>{
 const h=harness(),c=(await h.details(ref)).files[0].context;
 for(const q of [{audio:4096},{subtitle:-2},{force:'remux'},{start:0},{token:'x'},{audio:'3'},{audio_offset_ms:15001}])await assert.rejects(h.decision(c,q));assert.equal(h.requests.length,1);
 h.origin();await assert.rejects(h.decision(c));assert.equal(h.requests.length,1);
 const fresh=harness(),fc=(await fresh.details(ref)).files[0].context;fresh.change();await assert.rejects(fresh.decision(fc));assert.equal(fresh.requests.length,1);
 const page=harness(),pc=(await page.details(ref)).files[0].context;page.leave();await assert.rejects(page.decision(pc));assert.equal(page.requests.length,1);
});
test("actual4MiB streaming bound allows complete response and refuses plus1 without retry",async()=>{
 for(const extra of [0,1]){const raw=wire(),target=4*1024*1024+extra,text=raw.slice(0,-1)+',"padding":"'+'x'.repeat(target-raw.length-13)+'"}';assert.equal(Buffer.byteLength(text),target);const h=harness((u,o)=>response(o.method==='GET'?detail():text,u)),c=(await h.details(ref)).files[0].context;if(extra)await assert.rejects(h.decision(c));else assert.equal((await h.decision(c)).file_id,'9007199254740993');assert.equal(h.requests.length,2);}
 const h=harness((u,o)=>response(o.method==='GET'?detail():wire(),u,200,o.method==='GET'?{}:{headers:{'content-length':String(4*1024*1024+1)}})),c=(await h.details(ref)).files[0].context;await assert.rejects(h.decision(c));
});
test("redirects refusal statuses and foreign complete decision fields cannot retry or acquire session",async()=>{
 for(const status of [302,401,403,409,500]){const h=harness((u,o)=>response(o.method==='GET'?detail():wire(),u,o.method==='GET'?200:status)),c=(await h.details(ref)).files[0].context;await assert.rejects(h.decision(c));assert.equal(h.requests.length,2);if(status===401||status===403){await assert.rejects(h.decision(c));assert.equal(h.requests.length,2);}}
 for(const change of [s=>s.replace(base,'https://source.test/files/7'),s=>s.replace('"file_id":"9007199254740993"','"file_id":"7"'),s=>s.replace('"lifecycle_generation":9223372036854775807','"lifecycle_generation":1'),s=>s.replace('"sessions_url":"'+base+'/hls/sessions"','"sessions_url":"'+base+'/direct"')]){const h=harness((u,o)=>response(o.method==='GET'?detail():change(wire()),u)),c=(await h.details(ref)).files[0].context;await assert.rejects(h.decision(c));assert.equal(c.session_id,null);}
 const h=harness((u,o)=>response(o.method==='GET'?detail():wire(),u,200,o.method==='GET'?{}:{url:'https://source.test/decision',redirected:true})),c=(await h.details(ref)).files[0].context;await assert.rejects(h.decision(c));
});
test("blocked actual fetch aborts on leave auth replacement and explicit cancellation",async()=>{
 for(const mode of ['leave','change','cancel']){let started,aborted=false;const ready=new Promise(r=>started=r);const h=harness((u,o)=>{if(o.method==='GET')return response(detail(),u);started();return new Promise((_,reject)=>o.signal.addEventListener('abort',()=>{aborted=true;reject(new Error('aborted'));},{once:true}));}),c=(await h.details(ref)).files[0].context,abort=new AbortController(),pending=h.decision(c,{},abort.signal);await ready;if(mode==='cancel')abort.abort();else h[mode]();await assert.rejects(pending);assert.equal(aborted,true);assert.equal(h.requests.length,2);}
});

test("oversized request and malformed duplicate or UTF8 bodies refuse without fallback",async()=>{
 const h=harness(),c=(await h.details(ref)).files[0].context;h.overflow();await assert.rejects(h.decision(c));assert.equal(h.requests.length,1);
 for(const bad of [wire().replace('"method":"remux"','"method":"remux","method":"direct_play"'),new Uint8Array([0xff,0xfe])]){const x=harness((u,o)=>response(o.method==='GET'?detail():bad,u)),f=(await x.details(ref)).files[0].context;await assert.rejects(x.decision(f));assert.equal(x.requests.length,2);}
});
test("old account refusal cannot retire new account decision context",async()=>{
 let release,started;const ready=new Promise(r=>started=r);let posts=0;const h=harness((u,o)=>{if(o.method==='GET')return response(detail(),u);if(++posts===1){started();return new Promise(r=>release=()=>r(response(wire(),u,401)));}return response(wire(),u);});
 const old=(await h.details(ref)).files[0].context,pending=h.decision(old);await ready;h.change();const fresh=(await h.details(ref)).files[0].context;release();await assert.rejects(pending);assert.equal((await h.decision(fresh)).file_id,'9007199254740993');assert.equal(h.requests.at(-1).options.headers.authorization,'Bearer next');
});

// Synthetic B protocol envelopes exercise the shipped caller; these tests do
// not claim physical Source production or accepted socket settlement.
const sid="aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
function startReply(){return {session_id:sid,playlist_url:`/api/v1/hls/${sid}/master.m3u8`,vod:true,start_seconds:12.5,duration_ms:90000,media_origin_ms:0,control:{protocol:"plurx-playback-control-v1",url:`/api/v1/hls/${sid}/control`,generation:"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",control_epoch:1,next_exchange_ms:5000,lease_timeout_ms:300000}};}
function startBody(h){return {request_id:"cccccccc-cccc-4ccc-8ccc-cccccccccccc",playback_id:"browser-fixture",caps:h.caps(),start:12.5,force:"original",height:null,previous_session_id:null,control_sequence:null,reopen_reason:null,intent:null};}
test("HTTP shared playback opens a session with UUID request identities without randomUUID",async()=>{
 const {webcrypto}=require("node:crypto");
 for(const cryptoApi of [{getRandomValues:bytes=>webcrypto.getRandomValues(bytes)},undefined]){
  const h=harness((url,options)=>response(options.method==="GET"?detail():url.endsWith('/hls/sessions')?JSON.stringify(startReply()):wire(),url),{warn(){}},cryptoApi,"http://b.test");
  const context=(await h.details(ref)).files[0].context;
  await h.decision(context,{force:"transcode"});
  const result=await h.openSession(context,{height:720,force:"transcode"});
  assert.equal(result.session_id,sid);
  assert.equal(h.requests.length,3,"details, decision and actual Start all complete");
  const request=h.requests.at(-1),body=JSON.parse(request.options.body);
  assert.equal(request.url,"http://b.test"+base+"/hls/sessions");
  const ids=new Set([body.request_id]);for(let i=0;i<32;i++)ids.add(h.newRequestId());
  assert.equal(ids.size,33);for(const id of ids)assert.match(id,/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
 }
});
test("synthetic complete B Start retains original caps resume and explicit null fields",async()=>{
 const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(startReply()),u)),c=(await h.details(ref)).files[0].context,b=startBody(h),r=await h.start(c,b);
 assert.deepEqual(JSON.parse(h.requests[1].options.body),JSON.parse(JSON.stringify(b)));
 assert.equal(r._sharedContext.session_id,sid);assert.equal(r._sharedContext.source_file_id,'9007199254740993');assert.equal(r._sharedContext.source_ref.item_id,ref.item_id);assert.ok(!Object.keys(r).includes('_sharedContext'));
 for(const field of ['previous_session_id','control_sequence','reopen_reason','intent']){const before=h.requests.length;await assert.rejects(h.start(c,{...b,[field]:field==='control_sequence'?0:'unsupported'}),e=>e.code==='sharing_start_unsupported');assert.equal(h.requests.length,before);}
});
test("synthetic B Start carries a burn, an HDR10 ask and a Dolby Vision ask unchanged",async()=>{
 const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(startReply()),u)),c=(await h.details(ref)).files[0].context;
 for(const extra of [{subtitle_burn:0},{hdr10:true},{subtitle_burn:3,hdr10:false},{copy:true,preserve_dolby_vision:true}]){
  const b={...startBody(h),force:"transcode",height:720,...extra},before=h.requests.length;await h.start(c,b);
  assert.equal(h.requests.length,before+1);assert.deepEqual(JSON.parse(h.requests.at(-1).options.body),JSON.parse(JSON.stringify(b)));
 }
 const before=h.requests.length;
 for(const bad of [{subtitle_burn:0,native_subtitles:true},{subtitle_burn:-1},{subtitle_burn:4096},{subtitle_burn:"0"},{hdr10:"yes"},{subtitle_burn:0,presentation:"direct"}])
  await assert.rejects(h.start(c,{...startBody(h),...bad}),e=>e.code==='sharing_start_unsupported');
 assert.equal(h.requests.length,before);
});
test("synthetic B Start rejects foreign session URLs malformed generation and late login",async()=>{
 for(const mutate of [r=>r.playlist_url='/api/v1/hls/'+ref.import_id+'/master.m3u8',r=>r.control.url='https://source/control',r=>r.control.generation='7',r=>r.control.control_epoch=0,r=>{r.vod=false;delete r.media_origin_ms;},r=>{r.vod=false;r.control.lease_timeout_ms=60000;}]){
  const reply=startReply();mutate(reply);const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(reply),u)),c=(await h.details(ref)).files[0].context;await assert.rejects(h.start(c,startBody(h)));assert.equal(c.session_id,null);
 }
});
// The Source's growing copy reaches the web player as B's bounded view: it
// binds for this player's Start, which advertises the bounded-range timeline,
// and not for a Start that does not.
test("synthetic B Start binds a bounded view only for a bounded-range Start",async()=>{
 const reply={...startReply(),vod:false,media_origin_ms:-83};
 const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(reply),u)),c=(await h.details(ref)).files[0].context;
 const body=startBody(h);assert.ok(body.caps.transports.includes("hls-bounded-range-v1"));
 assert.equal((await h.start(c,body))._sharedContext.session_id,sid);
 const plain=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(reply),u)),pc=(await plain.details(ref)).files[0].context;
 const unadvertised=startBody(plain);unadvertised.caps={...unadvertised.caps,transports:["hls","progressive"]};
 await assert.rejects(plain.start(pc,unadvertised));assert.equal(pc.session_id,null);
});
test("ordered Shared beats retry identical payload then resync409 without replaying old position",async()=>{
 let posts=0,gets=0;const h=harness((u,o)=>{
  if(o.method==='GET'){gets++;const raw=JSON.parse(detail('9007199254740993','1'));raw.watch={sequence:gets===1?4:20};return response(JSON.stringify(raw,(_,v)=>v),u);}
  if(u.endsWith('/hls/sessions'))return response(JSON.stringify(startReply()),u);
  if(++posts===1)throw new Error('uncertain network');
  if(posts===3)return response(JSON.stringify({code:'sharing_progress_stale',current_sequence:20}),u,409);
  return response('{}',u);
 });
 // Use a safe lifecycle here because JSON.parse/stringify is only fixture setup.
 const first=await h.details(ref),c=(await h.start(first.files[0].context,startBody(h)))._sharedContext;
 await assert.rejects(h.progress(c,0,90000,false));assert.equal(await h.progress(c,1000,90000,false),false);
 const beats=h.requests.filter(r=>r.url.endsWith('/progress'));assert.equal(beats[0].options.body,beats[1].options.body);assert.equal(JSON.parse(beats[0].options.body).position_ms,0);
 assert.equal(await h.progress(c,2000,90000,false),false);assert.equal(gets,2);
 h.leave();assert.equal(await h.progress(c,3000,90000,false),true);
 const last=JSON.parse(h.requests.at(-1).options.body);assert.equal(last.sequence,21);assert.equal(last.position_ms,3000);assert.equal(last.session_id,sid);
 h.change();const n=h.requests.length;await assert.rejects(h.progress(c,4000,90000,false));assert.equal(h.requests.length,n);
});

test("late synthetic Start cannot attach after original account replacement",async()=>{
 let release,started;const ready=new Promise(r=>started=r);
 const h=harness((u,o)=>{if(o.method==='GET')return response(detail(),u);started();return new Promise(r=>release=()=>r(response(JSON.stringify(startReply()),u)));});
 const c=(await h.details(ref)).files[0].context,pending=h.start(c,startBody(h));await ready;h.change();release();await assert.rejects(pending);assert.equal(c.session_id,null);
});

test("two imports of the same Source item share ordered beats across B sessions",async()=>{
 const other={...ref,import_id:'44444444-4444-4444-8444-444444444444'},second='dddddddd-dddd-4ddd-8ddd-dddddddddddd';let starts=0;
 const h=harness((u,o)=>{
  if(o.method==='GET'){let raw=detail('9007199254740993','1');if(u.includes(other.import_id))raw=raw.replaceAll(ref.import_id,other.import_id);return response(raw.slice(0,-1)+',"watch":{"sequence":4}}',u);}
  if(u.endsWith('/hls/sessions')){const r=startReply();if(++starts===2){r.session_id=second;r.playlist_url=r.playlist_url.replaceAll(sid,second);r.control.url=r.control.url.replaceAll(sid,second);}return response(JSON.stringify(r),u);}
  return response('{}',u);
 });
 const a=(await h.start((await h.details(ref)).files[0].context,startBody(h)))._sharedContext;
 assert.equal(await h.progress(a,1000,90000,false),true);
 const b=(await h.start((await h.details(other)).files[0].context,startBody(h)))._sharedContext;
 assert.equal(await h.progress(b,2000,90000,false),true);
 const beats=h.requests.filter(r=>r.url.endsWith('/progress')).map(r=>JSON.parse(r.options.body));
 assert.deepEqual(beats.map(r=>r.sequence),[5,6]);assert.deepEqual(beats.map(r=>r.session_id),[sid,second]);
});

test("ordinary B Start playlist retains only closed unique native subtitle diagnostic query",async()=>{
 for(const query of ['?native=1&subtitle=2&diagnostic=video-only','?subtitle=-1','?native=0','?subtitle=00','?token=x','?native=1&native=0','?native=%31','?subtitle=4096','?','?diagnostic=upstream','\n']){
  const reply=startReply();reply.playlist_url+=query;
  const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(reply),u)),c=(await h.details(ref)).files[0].context;
  if(['?native=1&subtitle=2&diagnostic=video-only','?subtitle=-1','?native=0'].includes(query))assert.equal((await h.start(c,startBody(h))).playlist_url,reply.playlist_url);
  else await assert.rejects(h.start(c,startBody(h)));
 }
});

// Shared direct play: the same Start route, `presentation:"direct"`, and B's
// closed five-field reply. Synthetic envelopes, as above.
const dsid="eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
function directReply(id=dsid){return {presentation:"direct",session_id:id,url:`${base}/direct?session=${id}`,length:9007199254740991,mime:"video/mp4"};}
function directBody(h){return {...startBody(h),presentation:"direct"};}
test("synthetic direct Start binds only the exact five-field B reply to its own file alias",async()=>{
 const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(directReply()),u)),c=(await h.details(ref)).files[0].context,r=await h.start(c,directBody(h));
 assert.equal(h.requests[1].url,'https://b.test'+base+'/hls/sessions');assert.equal(JSON.parse(h.requests[1].options.body).presentation,'direct');
 assert.equal(r._sharedContext.session_id,dsid);assert.equal(r.url,base+'/direct?session='+dsid);assert.equal(r.length,9007199254740991);assert.equal(c.session_id,null);
 assert.equal(h.key(r._sharedContext),h.key(c));
 for(const mutate of [r=>r.presentation='vod',r=>r.url=`${base}/direct?session=${sid}`,r=>r.url=`/api/v1/files/7/direct?session=${dsid}`,
   r=>r.url=`${base}/direct?session=${dsid}&token=x`,r=>r.url=`https://source.test${base}/direct?session=${dsid}`,r=>r.url=`${base}/stream.mp4?session=${dsid}`,
   r=>r.session_id=dsid.toUpperCase(),r=>r.session_id=dsid.replace('4eee','1eee'),r=>r.length=-1,r=>r.length=1.5,r=>r.length='7',r=>r.length=9007199254740992,
   r=>r.mime='text/html',r=>r.control={url:`/api/v1/hls/${dsid}/control`},r=>delete r.mime,r=>r.playlist_url=`/api/v1/hls/${dsid}/master.m3u8`]){
  const reply=directReply();mutate(reply);const x=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(reply),u)),xc=(await x.details(ref)).files[0].context;
  await assert.rejects(x.start(xc,directBody(x)));assert.equal(xc.session_id,null);
 }
 // A direct ask never accepts an HLS reply, and an HLS ask never a direct one.
 const a=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(startReply()),u));await assert.rejects(a.start((await a.details(ref)).files[0].context,directBody(a)));
 const b=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(directReply()),u));await assert.rejects(b.start((await b.details(ref)).files[0].context,startBody(b)));
 // Closed presentation vocabulary and no subtitle ask on raw bytes, refused before any request.
 const d=harness(),dc=(await d.details(ref)).files[0].context;
 for(const body of [{...directBody(d),presentation:'live'},{...directBody(d),native_subtitles:true}])await assert.rejects(d.start(dc,body),e=>e.code==='sharing_start_unsupported');
 assert.equal(d.requests.length,1);
});
test("an expired direct play restarts as a fresh Start of its base file under the accepted login only",async()=>{
 const second='ffffffff-ffff-4fff-8fff-ffffffffffff';let starts=0;
 const h=harness((u,o)=>{if(o.method==='GET')return response(detail('9007199254740993','1'),u);if(u.endsWith('/hls/sessions'))return response(JSON.stringify(++starts===1?directReply():starts===2?directReply(second):startReply()),u);return response('{}',u);});
 const c=(await h.details(ref)).files[0].context,first=(await h.start(c,directBody(h)))._sharedContext;
 assert.equal(await h.progress(first,1000,90000,false),true);
 h.leave();
 const next=(await h.start(first,{...directBody(h),request_id:'dddddddd-dddd-4ddd-8ddd-dddddddddddd'}))._sharedContext;
 assert.equal(h.requests.at(-1).url,'https://b.test'+base+'/hls/sessions');assert.equal(next.session_id,second);assert.equal(h.key(next),h.key(c));
 assert.equal(await h.progress(next,2000,90000,false),true);
 assert.deepEqual(h.requests.filter(r=>r.url.endsWith('/progress')).map(r=>JSON.parse(r.options.body).session_id),[dsid,second]);
 // A compatibility move from direct to Copy HLS is also a fresh Start, and
 // so is the next move from that HLS session; an account change ends both.
 const hls=(await h.start(next,startBody(h)))._sharedContext;assert.equal(hls.session_id,sid);
 h.change();const n=h.requests.length;await assert.rejects(h.start(next,directBody(h)));await assert.rejects(h.start(hls,startBody(h)));assert.equal(h.requests.length,n);
});
// P0 reopen: B answers a directed change on a shared HLS session with
// `preparation: none`, and the client reopens with a fresh Start of the same
// file at the sampled position. Synthetic envelopes, as above.
test("a declined shared HLS change reopens as a fresh Start of its base file and carries the progress sequence",async()=>{
 const second='ffffffff-ffff-4fff-8fff-ffffffffffff';let starts=0,gets=0;
 const h=harness((u,o)=>{
  if(o.method==='GET'){gets++;return response(detail('9007199254740993','1').slice(0,-1)+',"watch":{"sequence":4}}',u);}
  if(u.endsWith('/hls/sessions')){const r=startReply();if(++starts===2){r.session_id=second;r.playlist_url=r.playlist_url.replaceAll(sid,second);r.control.url=r.control.url.replaceAll(sid,second);r.start_seconds=42.5;}return response(JSON.stringify(r),u);}
  if(u.includes("/decision?"))return response(wire("9007199254740993","1"),u);
  return response('{}',u);
 });
 const c=(await h.details(ref)).files[0].context,first=(await h.start(c,startBody(h)))._sharedContext;
 assert.equal(await h.progress(first,1000,90000,false),true);
 // The watch modal is not the detail page: the reopen runs under the
 // accepted login, not the page that launched it.
 h.leave();
 const d=await h.decision(first,{force:'transcode'});assert.equal(d.file_id,'9007199254740993');
 assert.equal(h.requests.at(-1).url,'https://b.test'+base+'/decision?force=transcode');
 const reopen={...startBody(h),request_id:'dddddddd-dddd-4ddd-8ddd-dddddddddddd',start:42.5,force:'transcode',height:480};
 const next=(await h.start(first,reopen))._sharedContext;
 const sent=JSON.parse(h.requests.at(-1).options.body);assert.equal(h.requests.at(-1).url,'https://b.test'+base+'/hls/sessions');
 for(const field of ['previous_session_id','control_sequence','reopen_reason','intent'])assert.equal(sent[field],null,field);
 assert.equal(sent.start,42.5);assert.equal(sent.playback_id,'browser-fixture');
 assert.equal(next.session_id,second);assert.equal(h.key(next),h.key(c));
 // The ordered sequence continues from the same watch state: no detail
 // re-read, no re-seed, the next beat names the new B session.
 assert.equal(await h.progress(next,42500,90000,false),true);
 const beats=h.requests.filter(r=>r.url.endsWith('/progress')).map(r=>JSON.parse(r.options.body));
 assert.deepEqual(beats.map(r=>[r.sequence,r.session_id,r.position_ms]),[[5,sid,1000],[6,second,42500]]);assert.equal(gets,1);
 // A lineage field is still refused for a reopen, before any request.
 const n=h.requests.length;await assert.rejects(h.start(next,{...reopen,previous_session_id:second}),e=>e.code==='sharing_start_unsupported');assert.equal(h.requests.length,n);
 h.change();await assert.rejects(h.decision(next));await assert.rejects(h.start(next,reopen));assert.equal(h.requests.length,n);
});

// B's prepared successor (P1/P2): B starts it and offers it on the
// predecessor's control channel; the client binds it, and only once B accepts
// the commit does the player name it. Synthetic envelopes, as above.
test("a shared prepared successor binds whole under the accepted login and the next beat names it",async()=>{
 const next='ffffffff-ffff-4fff-8fff-ffffffffffff',gen='99999999-9999-4999-8999-999999999999';let posts=0;
 const h=harness((u,o)=>{
  if(o.method==='GET')return response(detail('9007199254740993','1').slice(0,-1)+',"watch":{"sequence":4}}',u);
  if(u.endsWith('/hls/sessions'))return response(JSON.stringify(startReply()),u);
  if(++posts===2)throw new Error('uncertain network');
  return response('{}',u);
 });
 const c=(await h.details(ref)).files[0].context,first=(await h.start(c,startBody(h)))._sharedContext;
 assert.equal(first.control_generation,startReply().control.generation);assert.equal(first.control_epoch,1);
 assert.equal(await h.progress(first,1000,90000,false),true);
 const control={protocol:'plurx-playback-control-v1',url:`/api/v1/hls/${next}/control`,generation:gen,control_epoch:1,next_exchange_ms:5000,lease_timeout_ms:300000};
 const offer=(o={})=>({type:'prepare',action_id:'12121212-1212-4212-8212-121212121212',session_id:next,
   playlist_url:`/api/v1/hls/${next}/index.m3u8?native=1&subtitle=2`,media_origin_ms:0,control,
   effective_selection:{quality_auto:false,height:480,audio_track:null,subtitle_burn:null,audio_offset_ms:0,codec:'server_selected',dynamic_range:'sdr'},...o});
 // Strict: another B session, its own playlist, its own control bootstrap.
 for(const bad of [{session_id:sid},{session_id:next.toUpperCase()},{session_id:next.replace('4fff','1fff')},
   {playlist_url:`/api/v1/hls/${sid}/index.m3u8`},{playlist_url:`/api/v1/hls/${next}/video.m3u8`},{playlist_url:`/api/v1/hls/${next}/seg1.m4s`},
   {playlist_url:`https://source.test/api/v1/hls/${next}/index.m3u8`},{playlist_url:`/api/v1/hls/${next}/index.m3u8?token=x`},
   {control:{...control,url:`/api/v1/hls/${sid}/control`}},{control:{...control,url:`/api/v1/hls/${next}/status`}},
   {control:{...control,generation:startReply().control.generation}},{control:{...control,generation:'7'}},
   {control:{...control,control_epoch:0}},{control:{...control,lease_timeout_ms:60000}},{control:{...control,next_exchange_ms:1000}},
   {control:{...control,protocol:'plurx-playback-control-v2'}},{control:null},{media_origin_ms:1.5}])
  assert.throws(()=>h.successor(first,offer(bad)),JSON.stringify(bad));
 assert.throws(()=>h.successor(c,offer()),'an unstarted context has no successor');
 assert.equal(h.successor(first,offer({playlist_url:`/api/v1/hls/${next}/master.m3u8`})).session_id,next);
 h.leave(); // the watch modal outlives the page that opened it
 const bound=h.successor(first,offer());
 assert.equal(bound.session_id,next);assert.equal(bound.control_generation,gen);assert.equal(bound.control_epoch,1);assert.equal(h.key(bound),h.key(c));
 assert.equal(h.requests.length,3,'binding a successor sends nothing: B started it');
 // Status replies bind to the session the context started, incarnation and epoch included.
 const reply={subject:'shared',reference:{item:{...ref},file_id:'9007199254740993',revision,lifecycle_generation:1},session_id:next,incarnation_id:gen,control_epoch:1,status:{target_height:480}};
 assert.equal(h.status(bound,reply),reply.status);
 assert.equal(h.status(bound,{...reply,incarnation_id:startReply().control.generation}),null);
 assert.equal(h.status(first,reply),null);
 // A beat on the predecessor whose send is uncertain stays retained for it;
 // once the client has committed, the next beat names the successor with the
 // next sequence and the predecessor's beat is never resent under it.
 await assert.rejects(h.progress(first,2000,90000,false));
 assert.equal(await h.progress(bound,3000,90000,false),true);
 const beats=h.requests.filter(r=>r.url.endsWith('/progress')).map(r=>JSON.parse(r.options.body));
 assert.deepEqual(beats.map(r=>[r.sequence,r.session_id,r.position_ms]),[[5,sid,1000],[6,sid,2000],[7,next,3000]]);
 // A later change from the committed successor reopens as a fresh Start of the same file.
 await h.start(bound,{...startBody(h),request_id:'dddddddd-dddd-4ddd-8ddd-dddddddddddd'});
 assert.equal(h.requests.at(-1).url,'https://b.test'+base+'/hls/sessions');
 h.change();assert.throws(()=>h.successor(first,offer()),'an account change ends the accepted login');
});

function hlsHevcHarness(){
 const source=fs.readFileSync(WEB+"player/decode-tiers.js","utf8");
 const tiers=source.slice(source.indexOf("const HEVC_TIERS="),source.indexOf("// Fold a per-tier"));
 const context=vm.createContext({});
 vm.runInContext(tiers+fn("player/decode-tiers.js","hevcTierSummary")+fn("player/decode-tiers.js","hlsHevcSampleEntries")+"this.probe=hlsHevcSampleEntries;",context);
 return context.probe;
}
test("HLS HEVC requires selected MSE transport and every claimed profile",async()=>{
 const probe=hlsHevcHarness(), queries=[];
 const injected={nativeHls:false,hlsJsSupported:true,mediaSource:{isTypeSupported:t=>t.includes("mp4a.40.2")},mediaCapabilities:{decodingInfo:async c=>{queries.push(c);return {supported:true};}}};
 assert.deepEqual(Array.from(await probe([true,true,false,true,false],[false,false,false,true,false],injected)),["hvc1"]);
 assert.ok(queries.every(c=>c.type==="media-source"));
 assert.ok(queries.some(c=>c.video.transferFunction==="pq"));
 for(const override of [{nativeHls:true},{hlsJsSupported:false},{mediaSource:{isTypeSupported:()=>false}},{mediaCapabilities:{decodingInfo:async()=>({supported:false})}}])
  assert.deepEqual(Array.from(await probe([true,true,false,true,false],null,{...injected,...override})),[]);
});
test("macOS Safari from the qualified 27.2 floor claims native HEVC HLS despite a negative standalone hev1 probe",async()=>{
 const probe=hlsHevcHarness();
 const tiers=[true,true,true,true,true], pq=[false,false,false,true,true];
 const videoElement={canPlayType:type=>type==="application/vnd.apple.mpegurl"?"maybe":""};
 const mac=v=>`Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/${v} Safari/605.1.15`;
 const native={nativeHls:true,userAgent:mac("27.2"),maxTouchPoints:0,videoElement};
 assert.equal(videoElement.canPlayType('video/mp4; codecs="hev1.2.4.L153.B0"'),"");
 // A floor, not a pin: a point update must not withdraw the claim (27.3 did).
 for(const v of ["27.2","27.2.1","27.3","27.10","28","28.0"])
  assert.deepEqual(Array.from(await probe(tiers,pq,{...native,userAgent:mac(v)})),["hvc1","hev1"],v);
 assert.deepEqual(Array.from(await probe(tiers,null,native)),[]);
 for(const override of [
  {nativeHls:false,hlsJsSupported:false},
  {maxTouchPoints:5},
  {maxTouchPoints:5,userAgent:mac("27.3")},
  {videoElement:{canPlayType:()=>""}},
  {userAgent:mac("27.1")},
  {userAgent:mac("27")},
  {userAgent:mac("26.4")},
  // The token must be Version/ itself, not the tail of another product token.
  {userAgent:"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) FooVersion/99.0 Version/26.0 Safari/605.1.15"},
  {userAgent:"Mozilla/5.0 (iPhone; CPU iPhone OS 27_3 like Mac OS X) Version/27.3 Mobile/15E148 Safari/604.1"},
  {userAgent:"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/147.0.0.0 Safari/537.36"},
  {userAgent:"Mozilla/5.0 (Macintosh; Intel Mac OS X 15.7; rv:147.0) Gecko/20100101 Firefox/147.0"},
 ]) assert.deepEqual(Array.from(await probe(tiers,pq,{...native,...override})),[],JSON.stringify(override.userAgent||override));
});


test("Shared Start keeps a bounded typed refusal instead of reporting a decision failure",async()=>{
 for(const [code,message]of [["sharing_start_unresolved","could not confirm playback preparation"],["sharing_start_deadline","took too long"],["sharing_start_capacity","is busy"]]){
  const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify({code,message:"untrusted peer detail"}),u,o.method==='GET'?200:503));
  const c=(await h.details(ref)).files[0].context;
  await assert.rejects(h.start(c,startBody(h)),e=>e.status===503&&e.code===code&&e.message.includes(message)&&!e.message.includes("untrusted"));
 }
 for(const body of ["not JSON",JSON.stringify({code:"private_source_reason",message:"secret upstream path"}),"x".repeat(16385)]){
  const h=harness((u,o)=>response(o.method==='GET'?detail():body,u,o.method==='GET'?200:503));
  const c=(await h.details(ref)).files[0].context;
  await assert.rejects(h.start(c,startBody(h)),e=>e.status===503&&e.code===undefined&&e.message==="Shared playback could not prepare.");
 }
});


// The decision a Plex file answers (plurxd plex_source::decision, built as
// the closed engine decision): transcode only, the Start as its play URL, no
// candidates, every subtitle burned.
function plexWire(id="9007199254740993",life="9223372036854775807"){return `{"file_id":"${id}","reference":{"item":${JSON.stringify(ref)},"file_id":"${id}","revision":"${revision}","lifecycle_generation":${life}},"vod_indexed":false,"method":"transcode","reasons":["Plex transcodes this title"],"transcode_audio":true,"delivered_audio":{"action":{"kind":"encode","codec":"aac","channels":2,"bitrate_kbps":160,"sample_rate":48000},"reason":"fixed"},"preserve_dolby_vision":false,"convert_dolby_vision":false,"container":"mpegts","delivered_dynamic_range":"sdr","play_url":"${base}/hls/sessions","delivery":{"mode":"transcode","sessions_url":"${base}/hls/sessions","audio":1},"source":{"container":"mkv","video_codec":"hevc","video_profile":"main 10","width":3840,"height":2160,"bit_depth":10,"hdr":"hdr10","hdr_format":"HDR10","bitrate":12528000,"duration_ms":7200000},"audio":[{"index":1,"codec":"eac3","channels":6,"language":"eng","title":null,"default":true}],"subtitles":[{"index":2,"codec":"subrip","language":"eng","title":null,"default":false,"forced":false,"text":true,"native":false},{"index":3,"codec":"ass","language":"eng","title":null,"default":false,"forced":false,"text":false,"native":false}],"selection":{"audio_index":1,"subtitle_index":2,"subtitle_requires_burn_in":true,"subtitle_burn_in_blocked_by_hdr":false},"markers":[],"audio_offset_ms":0,"declared_offset_ms":null,"ladder":[{"height":1080,"total_kbps":8160,"peak_kbps":12160}]}`;}
test("a Plex file's transcode decision validates with the Start as its play URL",async()=>{
 const h=harness((u,o)=>response(o.method==='GET'?detail():plexWire(),u)),c=(await h.details(ref)).files[0].context;
 for(const force of ['auto','transcode']){const d=await h.decision(c,{force,audio:1,subtitle:2});
  assert.equal(d.method,'transcode');assert.equal(d.play_url,base+'/hls/sessions');assert.equal(d.delivery.sessions_url,d.play_url);assert.equal(d.container,'mpegts');assert.equal(d.quality_candidates,undefined);assert.ok(d.subtitles.every(t=>t.native===false));assert.equal(d.selection.subtitle_requires_burn_in,true);}
 // The Start URL is the only non-progressive play URL a decision may name.
 for(const change of [s=>s.replaceAll(base+'/hls/sessions',base+'/hls/other'),s=>s.replace('"play_url":"'+base+'/hls/sessions"','"play_url":"'+base+'/hls/sessions?x=1"')]){const x=harness((u,o)=>response(o.method==='GET'?detail():change(plexWire()),u)),f=(await x.details(ref)).files[0].context;await assert.rejects(x.decision(f));}
});
test("a sharing host's own-server failure keeps its neutral reason; unknown reasons and Cinema answers keep the code's sentence",async()=>{
 for(const [code,reason,message]of [["sharing_decision_unavailable","source_unreachable","isn't reachable right now"],
   ["sharing_decision_unavailable","source_credentials_rejected","no longer accepts Cinema's sign-in"],
   ["sharing_decision_unavailable","source_access_refused","refused access"],
   ["sharing_source_unavailable","source_protocol","does not understand"],
   ["sharing_decision_unavailable","plex_server_unreachable","could not determine how to play this file"],
   ["sharing_decision_unavailable",null,"could not determine how to play this file"]]){
  const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify({code,message:"untrusted peer detail",...(reason?{reason}:{})}),u,o.method==='GET'?200:503),{warn(){}});
  const c=(await h.details(ref)).files[0].context;
  await assert.rejects(h.decision(c),e=>e.code===code&&e.message.includes(message)&&!e.message.includes("untrusted")&&!/Plex/.test(e.message)&&(e.reason??null)===(reason&&reason.startsWith("source_")?reason:null));
 }
});
test("a dead Plex import token tells an administrator what to do and anyone else whom to ask",async()=>{
 for(const [admin,message]of [[false,"An administrator needs to refresh the Plex import."],[true,"can refresh it under Settings → Account → Your Plex servers; anyone else disconnects it under Settings → Sharing, imports it again and assigns its libraries again."]]){
  const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify({code:"sharing_plex_token_rejected",message:"untrusted"}),u,o.method==='GET'?200:409),{warn(){}});
  const c=(await h.details(ref)).files[0].context;
  h.admin(admin);
  await assert.rejects(h.start(c,startBody(h)),e=>e.status===409&&e.code==="sharing_plex_token_rejected"&&e.message.includes(message));
 }
});
test("a Plex server's refusal keeps its typed reason and the viewer's authorization",async()=>{
 for(const [code,status,message]of [["sharing_plex_remote_not_allowed",422,"This Plex server does not allow playback away from its home network."],
   ["sharing_plex_viewer_link_required",409,"link a Plex account it is shared with under Settings → Account"],["sharing_plex_viewer_address_unverified",409,"cannot confirm where you are watching from"],
   ["sharing_plex_subtitle_unsupported",422,"can only be burned in"],["sharing_plex_viewer_relink_required",409,"Link it again under Settings → Account"],
   ["sharing_plex_viewer_not_permitted",409,"Your Plex account cannot play this title"],["sharing_plex_viewer_token_rejected",409,"refused your Plex account"],
   ["sharing_plex_token_rejected",409,"An administrator needs to refresh the Plex import"],["sharing_plex_account_unavailable",503,"could not confirm your linked Plex account"]]){
  const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify({code,message:"untrusted peer detail"}),u,o.method==='GET'?200:status),{warn(){}});
  const c=(await h.details(ref)).files[0].context;
  await assert.rejects(h.start(c,startBody(h)),e=>e.status===status&&e.code===code&&e.message.includes(message)&&!e.message.includes("untrusted"));
  // Not an authorization loss: the same context starts again.
  const before=h.requests.length;await assert.rejects(h.start(c,startBody(h)),e=>e.code===code);assert.equal(h.requests.length,before+1);
 }
 // A Plex answer is a VOD from zero; anything else is refused before it binds.
 const plex={...startReply(),start_seconds:0,encoder:"plex",ladder:[{height:404,total_kbps:2128,peak_kbps:3128}]};
 const p=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(plex),u)),pc=(await p.details(ref)).files[0].context;
 assert.equal((await p.start(pc,startBody(p))).vod,true);
 const q=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify({...plex,vod:false,media_origin_ms:undefined}),u)),qc=(await q.details(ref)).files[0].context;
 await assert.rejects(q.start(qc,startBody(q)));
});


test("Shared Start sends the viewer start clock and a typed not-yet reaches the create ladder",async()=>{
 const P=require("../../"+WEB+"playback-policy.js");
 const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(startReply()),u)),c=(await h.details(ref)).files[0].context;
 await h.start(c,startBody(h),null,7300.9);
 assert.equal(h.requests.at(-1).options.headers["x-plurx-startup-remaining-ms"],"7300","the same header a Local create sends");
 const plain=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify(startReply()),u)),pc=(await plain.details(ref)).files[0].context;
 await plain.start(pc,startBody(plain));
 assert.equal(plain.requests.at(-1).options.headers["x-plurx-startup-remaining-ms"],undefined,"no clock, no header");
 for(const code of ["startup_timeout","media_session_overloaded"]){
  const x=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify({code,message:"untrusted peer detail"}),u,o.method==='GET'?200:503,o.method==='GET'?{}:{headers:{"retry-after":"1"}}),{warn(){}});
  const xc=(await x.details(ref)).files[0].context;
  await assert.rejects(x.start(xc,startBody(x),null,9000),e=>{
   assert.equal(e.code,code);assert.equal(e.streamFailure.code,code);assert.equal(e.streamFailure.status,503);
   assert.ok(!e.streamFailure.message.includes("untrusted"));
   assert.equal(P.classifyStreamFailure({status:e.streamFailure.status,code:e.streamFailure.code,context:"start"}),"create_503_not_yet");
   assert.equal(P.createRetryStep({attempt:0,elapsedMs:0,source:"create_503_not_yet"}).action,"retry");
   return true;});
 }
 const t=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify({code:"sharing_start_unresolved",message:"x"}),u,o.method==='GET'?200:503),{warn(){}}),tc=(await t.details(ref)).files[0].context;
 await assert.rejects(t.start(tc,startBody(t),null,9000),e=>e.code==="sharing_start_unresolved"&&e.streamFailure===undefined);
});
test("a streamed Shared authorization refusal retires context without draining its body",async()=>{
 for(const status of [401,403]){
  let cancelled=false;
  const h=harness((u,o)=>{
   if(o.method==='GET')return response(detail(),u);
   const r=new Response(new ReadableStream({pull(){return new Promise(()=>{});},cancel(){cancelled=true;}}),{status});
   Object.defineProperty(r,'url',{value:u});return r;
  });
  const c=(await h.details(ref)).files[0].context;
  await assert.rejects(h.decision(c),e=>e.status===status&&e.message.includes("authorization"));
  assert.equal(cancelled,true,"refused body is cancelled without waiting on a chunk");
  const before=h.requests.length;await assert.rejects(h.decision(c));assert.equal(h.requests.length,before,"refused context retires before another request");
 }
});


test("Shared authorization refusal invalidates accepted sessions as well as page contexts",async()=>{
 for(const status of [401,403]){
  const h=harness((u,o)=>response(o.method==='GET'?detail():u.endsWith('/hls/sessions')?JSON.stringify(startReply()):'{}',u,o.method==='GET'||u.endsWith('/hls/sessions')?200:status));
  const baseContext=(await h.details(ref)).files[0].context;
  const bound=(await h.start(baseContext,startBody(h)))._sharedContext;
  await assert.rejects(h.decision(bound),e=>e.status===status);
  const before=h.requests.length;
  await assert.rejects(h.decision(bound));
  await assert.rejects(h.start(bound,startBody(h)));
  await assert.rejects(h.progress(bound,1000,90000,false));
  await assert.rejects(h.decision(baseContext));
  assert.equal(h.requests.length,before,"no accepted-session or page request survives authorization refusal");
 }
});

test("shared details connection failures keep their typed reason before any playback decision",async()=>{
 for(const [code,status,message]of [["sharing_source_unavailable",503,"could not reach the sharing host"],["sharing_metadata_capacity",429,"busy loading library details"]]){
  const diagnostics=[],logger={warn:(message,facts)=>diagnostics.push({message,...facts})};
  const h=harness(url=>response(JSON.stringify({code,message:"private upstream detail"}),url,status),logger);
  await assert.rejects(h.details(ref),error=>error.status===status&&error.code===code&&error.message.includes(message)&&!error.message.includes("private"));
  assert.equal(h.requests.length,1,"a failed details read never starts a playback decision");
  assert.deepEqual(diagnostics,[{message:"Shared playback request refused",status,mode:"page",code}]);
 }
});

test("shared client refusal logs only its fixed validation phase and HTTP status",async()=>{
 const diagnostics=[],logger={warn:(message,facts)=>diagnostics.push({message,...facts})};
 const foreign=JSON.parse(detail());foreign.item.source="foreign";foreign.peer_secret="must-not-be-logged";
 const h=harness(url=>response(JSON.stringify(foreign),url),logger);
 await assert.rejects(h.details(ref),error=>error.stage==="details_identity"&&error.code==="sharing_client_contract");
 assert.deepEqual(diagnostics,[{message:"Shared playback response refused",stage:"details_identity"}]);
 diagnostics.length=0;
 const refused=harness((url,options)=>response(options.method==="GET"?detail():JSON.stringify({code:"unknown_peer_code",error:"must-not-be-logged"}),url,options.method==="GET"?200:502),logger);
 const c=(await refused.details(ref)).files[0].context;await assert.rejects(refused.decision(c));
 assert.deepEqual(diagnostics,[{message:"Shared playback request refused",status:502,mode:"page",code:"unrecognized_refusal"}]);
 assert.equal(JSON.stringify(diagnostics).includes("must-not-be-logged"),false);
});

test("bounded shared attachment maps ninety-minute film time into its item and keeps full-title fallback",()=>{
 const attached=[];const player={fileId:7,method:'remux'};
 const c=vm.createContext({PLAYER:player,clearEffectiveProcessing(){},stopPlaybackControl(){},
  playbackEnhancementFromWire:()=>null,attachHls:(video,url,at)=>attached.push({url,at}),
  startPlaybackControl(){},effectiveHdrProcessing:()=>null,renderPlayerInfo(){},markPlaybackControlSeekExecuted(){}});
 vm.runInContext(fn('player/directed-change.js','attachSession'),c);
 const range={session_id:'range',playlist_url:'/range.m3u8',vod:false,media_origin_ms:5398000,start_seconds:5398};
 assert.equal(c.attachSession({},player,range,5400),5400);
 assert.equal(attached[0].at,2);assert.equal(player.offset,5398);assert.equal(player.vod,false);
 assert.equal(player.controlPositionHintSec,5400);
 c.attachSession({},player,{...range,vod:true},5400);
 assert.equal(player.vod,false,'completed nonzero range still has its explicit origin');
 c.attachSession({},player,{...range,vod:true,media_origin_ms:0,start_seconds:0},5400);
 assert.equal(attached.at(-1).at,5400);assert.equal(player.vod,true);
});

test("bounded seek reopens outside advertised coverage and prepared clock keeps source origin",()=>{
 const policy=require('../../crates/plurxd/src/web/playback-policy.js');
 const c=vm.createContext({});
 for(const name of ['sessionMediaOriginMs','realMediaPositionMs','preparedLocalPositionMs'])
  vm.runInContext(fn('player/prepared-replacement.js',name),c);
 const origin=c.sessionMediaOriginMs({vod:false,media_origin_ms:5398000});
 assert.equal(c.preparedLocalPositionMs(5402000,origin),4000);
 assert.equal(c.realMediaPositionMs(4000,origin,false),5402000);
 assert.equal(c.sessionMediaOriginMs({vod:true,media_origin_ms:5398000}),5398000);
 const window={method:'remux',vod:false,copyHls:true,bufferedMs:[{from:5398000,through:5428000}],
  seekableMs:[{from:5398000,through:5428000}]};
 assert.equal(policy.seekRoute({...window,targetMs:5405000}).route,'local');
 assert.equal(policy.seekRoute({...window,targetMs:6000000}).route,'reopen');
});

test("a bounded EVENT ending without title duration never marks the title watched",async()=>{
 const reports=[];let finished=0;
 const player={fileId:7,rangePresentation:true};
 const c=vm.createContext({PLAYER:player,playbackOwnsAttachedMedia:()=>true,
  playbackContinuation:()=>()=>true,pbTotalSec:()=>0,pbPosSec:()=>5400,
  reportProgress:async(id,watched)=>reports.push({id,watched}),finishPlayback:()=>++finished});
 vm.runInContext(fn('player/autoplay-next.js','handleEnded'),c);
 await c.handleEnded(7);
 assert.deepEqual(reports,[{id:7,watched:false}]);assert.equal(finished,0);
});


test("signed bounded origins preserve preroll and prepared replacement title clocks",()=>{
 const attached=[],player={fileId:7,method:'remux'};
 const c=vm.createContext({PLAYER:player,clearEffectiveProcessing(){},stopPlaybackControl(){},
  playbackEnhancementFromWire:()=>null,attachHls:(video,url,at)=>attached.push(at),
  startPlaybackControl(){},effectiveHdrProcessing:()=>null,renderPlayerInfo(){},markPlaybackControlSeekExecuted(){}});
 for(const name of ['sessionMediaOriginMs','realMediaPositionMs','preparedLocalPositionMs'])
  vm.runInContext(fn('player/prepared-replacement.js',name),c);
 vm.runInContext(fn('player/directed-change.js','attachSession'),c);
 const origin=c.sessionMediaOriginMs({vod:false,media_origin_ms:-83});
 assert.equal(origin,-83);
 c.attachSession({},player,{session_id:'range',playlist_url:'/range.m3u8',vod:false,media_origin_ms:-83},0);
 assert.equal(attached[0],0.083);assert.equal(player.offset,-0.083);
 assert.equal(c.preparedLocalPositionMs(0,origin),83);
 assert.equal(c.realMediaPositionMs(83,origin,false),0);
 assert.equal(c.realMediaPositionMs(0,origin,false),0);
 const film=c.realMediaPositionMs(1083,origin,false),nextOrigin=-41;
 assert.equal(c.preparedLocalPositionMs(film,nextOrigin),1041);
 assert.equal(c.realMediaPositionMs(1041,nextOrigin,false),film);
 const policy=require('../../crates/plurxd/src/web/playback-policy.js');
 const window={method:'remux',vod:false,copyHls:true,bufferedMs:[{from:0,through:4917}],seekableMs:[{from:0,through:4917}]};
 assert.equal(policy.seekRoute({...window,targetMs:0}).route,'local');
 assert.equal(policy.seekRoute({...window,targetMs:6000}).route,'reopen');
});
// A Plex server that will not play a file directly answers a direct Start
// with a 422 that is not final: the player decides once more with
// force=transcode and starts that plan, and never a second time.
test("a Plex direct refusal keeps its typed sentence and the viewer's authorization",async()=>{
 const sentence="This Plex server will not play this file directly.";
 const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify({code:"sharing_plex_direct_unavailable",message:"untrusted peer detail"}),u,o.method==='GET'?200:422),{warn(){}});
 const c=(await h.details(ref)).files[0].context;
 await assert.rejects(h.start(c,startBody(h)),e=>e.status===422&&e.code==="sharing_plex_direct_unavailable"&&e.message===sentence&&!e.streamFailure);
 const before=h.requests.length;await assert.rejects(h.start(c,startBody(h)),e=>e.code==="sharing_plex_direct_unavailable");assert.equal(h.requests.length,before+1);
 const made=h.plexDirectUnavailable();assert.equal(made.status,422);assert.equal(made.code,"sharing_plex_direct_unavailable");assert.equal(made.message,sentence);
});
test("a Plex direct refusal re-decides once with force=transcode and a re-decided open never re-decides",async()=>{
 const plays=[],forces=[],failed=[],refused=Object.assign(new Error("refused"),{code:"sharing_plex_direct_unavailable"});
 const ctx=vm.createContext({console:{warn(){}},qualityForce:()=>"auto"});
 vm.runInContext(`let PENDING_ATTEMPT_REASON=null,METHOD="direct_play";
  function play(...args){plays.push(args);}
  async function askDecision(file,force){forces.push(force);return {method:METHOD};}
  const SHARED_DECISION={plexDirectUnavailable:()=>Object.assign(new Error("again"),{code:"sharing_plex_direct_unavailable"})};
  `+fn("player/decode-tiers.js","redecidePlexDirect")+"\n"+fn("player/decode-tiers.js","decideForPlay")+
  `\nthis.t={redecide:redecidePlexDirect,decide:decideForPlay,reason:()=>PENDING_ATTEMPT_REASON,method:m=>{METHOD=m;}};`,Object.assign(ctx,{plays,forces}));
 const t=ctx.t,meta={fileContext:"ctx"},intent={wantsPlayback:true,selection:{audio:2},audioOffsetMs:0,peakIncumbent:null};
 // The first refusal reopens the same title, at the same place, forced.
 assert.equal(t.redecide(refused,"7","Title",5000,9000,meta,intent),true);
 assert.equal(plays.length,1);const [fileId,title,resumeMs,knownDurMs,m,reserved,retry]=plays[0];
 assert.deepEqual([fileId,title,resumeMs,knownDurMs,m,reserved],["7","Title",5000,9000,meta,null]);
 assert.equal(retry.forceDecision,"transcode");assert.equal(retry.plexDirectRedecided,true);assert.equal(retry.selection,intent.selection);assert.equal(t.reason(),"retry");
 // Never twice, and never for any other refusal (remote-not-allowed stays final).
 assert.equal(t.redecide(refused,"7","Title",5000,9000,meta,{...intent,plexDirectRedecided:true}),false);
 for(const code of ["sharing_plex_remote_not_allowed","sharing_start_unsupported",undefined])assert.equal(t.redecide(Object.assign(new Error("x"),{code}),"7","Title",0,0,meta,intent),false);
 assert.equal(t.redecide(null,"7","Title",0,0,meta,intent),false);
 assert.equal(plays.length,1);
 const attempt=extra=>({fileId:"7",selection:{},preparation:{run:f=>f(null)},openIsCurrent:()=>true,failPreparation:e=>failed.push(e),...extra});
 // The re-decided open asks with force=transcode and starts what it answers.
 t.method("transcode");
 assert.equal((await t.decide(attempt({forceDecision:"transcode",plexDirectRedecided:true}))).decision.method,"transcode");
 assert.deepEqual(forces,["transcode"]);assert.equal(failed.length,0);
 // A forced decision that still offers direct play surfaces the refusal.
 t.method("direct_play");
 assert.equal(await t.decide(attempt({forceDecision:"transcode",plexDirectRedecided:true})),null);
 assert.equal(failed.length,1);assert.equal(failed[0].code,"sharing_plex_direct_unavailable");assert.equal(plays.length,1);
 // An ordinary open keeps the viewer's quality force.
 t.method("transcode");await t.decide(attempt({}));assert.deepEqual(forces,["transcode","transcode","auto"]);
});
test("both shared direct Starts hand a Plex direct refusal to the one re-decide",()=>{
 const tiers=fs.readFileSync(WEB+"player/decode-tiers.js","utf8");
 const initial=tiers.slice(tiers.indexOf("if(initialRoute==='shared_direct')"),tiers.indexOf("if(initialRoute==='copy_hls')"));
 assert.match(initial,/if\(openIsAttached\(\)&&!redecidePlexDirect\(e,/);assert.match(initial,/plexDirectRedecided:attempt\.plexDirectRedecided/);
 const change=fn("player/decode-tiers.js","executePlaybackMediaChange");
 assert.match(change,/if\(change\.sharedDirect&&redecidePlexDirect\(e,/);
});

test("every refusal that offers Convert says so, and a refused source declaration is one of them",()=>{
 const tiers=fs.readFileSync(WEB+"player/decode-tiers.js","utf8"),line=tiers.split("\n").find(l=>l.includes("const copyRefused="));
 assert.ok(line);
 const offered=[...line.matchAll(/error\.code==="([a-z_]+)"/g)].map(m=>m[1]),decision=fs.readFileSync(WEB+"core/shared-decision.js","utf8");
 assert.ok(offered.includes("source_declaration_unsupported"));
 assert.ok(offered.includes("copy_recipe_disagrees"));
 for(const code of offered){const m=decision.match(new RegExp(code+':"([^"]+)"'));assert.ok(m,code);assert.ok(m[1].endsWith("Convert it to play."),code);}
});
// tests/sharing/protocol-cases.json `start_refusals`, the rows Swift and
// Kotlin read too: B's typed answers keep their status, a bare or
// status-only answer keeps no code, and only the shared retry class reaches
// the create ladder.
test("fixture start_refusals: only the shared retry class reaches the create ladder",async()=>{
 const F=JSON.parse(fs.readFileSync("tests/sharing/protocol-cases.json","utf8")).start_refusals,P=require("../../"+WEB+"playback-policy.js");
 const retried=new Set(),rows=F.rows.filter(row=>row.layer==="client");
 assert.ok(rows.length>=10);
 for(const row of rows){
  const text=row.body===null?"":typeof row.body==="string"?row.body:JSON.stringify(row.body);
  const h=harness((u,o)=>response(o.method==='GET'?detail():text,u,o.method==='GET'?200:row.status),{warn(){}});
  const c=(await h.details(ref)).files[0].context;
  await assert.rejects(row.route==="decision"?h.decision(c):h.start(c,startBody(h),null,9000),e=>{
   assert.equal(e.status,row.status,row.id);assert.equal(!!e.streamFailure,row.retry,row.id);
   if(row.code===null)assert.equal(e.code,undefined,row.id);
   if(e.streamFailure){retried.add(e.code);assert.equal(P.classifyStreamFailure({status:e.streamFailure.status,code:e.streamFailure.code,context:"start"}),"create_503_not_yet",row.id);}
   return true;});
 }
 assert.deepEqual([...retried].sort(),[...F.retry_codes].sort());
 // The web's closed table says what the server's own `message` says (both
 // are held to `sentences`), for every code a shared Start or decision answers.
 for(const [code,sentence] of Object.entries(F.sentences)){
  const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify({code,message:"peer text"}),u,o.method==='GET'?200:503),{warn(){}});
  const c=(await h.details(ref)).files[0].context;
  await assert.rejects(h.start(c,startBody(h),null,9000),e=>{assert.equal(e.message,sentence,code);return true;});
 }
 const h=harness((u,o)=>response(o.method==='GET'?detail():JSON.stringify({code:"some_future_code",message:"peer text"}),u,o.method==='GET'?200:503),{warn(){}});
 await assert.rejects(h.start((await h.details(ref)).files[0].context,startBody(h),null,9000),e=>e.message===F.fallback);
 for(const row of rows)if(row.code!==null&&row.body&&typeof row.body==="object"&&![401,403].includes(row.status))
  assert.equal(row.body.message,Object.hasOwn(F.sentences,row.code)?F.sentences[row.code]:F.fallback,row.id);
});

test("protocol fixture item_watch: a sequence-0 Plex resume point is accepted and the first beat follows it",async()=>{
 const rows=JSON.parse(fs.readFileSync("tests/sharing/protocol-cases.json","utf8")).item_watch.rows.filter(r=>r.layer!=="b");
 assert.ok(rows.some(r=>r.watch.sequence===0));
 for(const row of rows){
  const h=harness((u,o)=>{
   if(o.method==='GET'){const raw=JSON.parse(detail('9007199254740993','1'));raw.watch=row.watch;return response(JSON.stringify(raw),u);}
   if(u.endsWith('/hls/sessions'))return response(JSON.stringify(startReply()),u);
   return response('{}',u);
  });
  const first=await h.details(ref),c=(await h.start(first.files[0].context,startBody(h)))._sharedContext;
  await h.progress(c,1000,90000,false);
  const beat=JSON.parse(h.requests.filter(r=>r.url.endsWith('/progress')).at(-1).options.body);
  assert.equal(beat.sequence,row.first_beat_sequence,row.id);
 }
});
test("a refused shared decision or start is recorded as playback with the sharing host's typed code",async()=>{
 const refusal={"/decision":[503,"sharing_decision_unavailable"],"/hls/sessions":[422,"copy_target_exceeded"]};
 const h=harness((url,o)=>{if(o.method==="GET")return response(detail(),url);const [status,code]=refusal[url.endsWith("/hls/sessions")?"/hls/sessions":"/decision"];return response(JSON.stringify({code,message:"CANARY peer prose"}),url,status);},{warn(){}});
 const context=(await h.details(ref)).files[0].context;
 await assert.rejects(h.decision(context,{force:"auto"}));
 await assert.rejects(h.start(context,startBody(h)));
 assert.deepEqual(h.observed(),[
  {domain:"network",kind:"request",route:"browse",method:"GET",status:200},
  {domain:"network",kind:"request",route:"playback",method:"POST",status:503,code:"sharing_decision_unavailable"},
  {domain:"network",kind:"request",route:"playback",method:"POST",status:422,code:"copy_target_exceeded"}]);
});
test("an unanswered shared start is a network error, and nothing is recorded once the account changed",async()=>{
 let h=harness((url,o)=>{if(o.method==="GET")return response(detail(),url);throw new TypeError("Failed to fetch");});
 let context=(await h.details(ref)).files[0].context;
 await assert.rejects(h.start(context,startBody(h)));
 assert.deepEqual(h.observed().at(-1),{domain:"network",kind:"error",route:"playback",method:"POST",failure:"browser_network"});
 h=harness((url,o)=>{if(o.method==="GET")return response(detail(),url);h.change();throw new TypeError("Failed to fetch");});
 context=(await h.details(ref)).files[0].context;
 await assert.rejects(h.start(context,startBody(h)));
 assert.equal(h.observed().length,1,"only the details read made under the first account");
});
