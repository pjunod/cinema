"use strict";
// A failed movie start or Live TV channel start has to reach a diagnostic
// report as a refused playback / Live TV request carrying the server's typed
// code. These drive the real wire, recorder and api.js with a stubbed fetch,
// and read the report the recorder would export.
const {test}=require('node:test'),assert=require('node:assert/strict');
const fs=require('node:fs'),vm=require('node:vm');
const {webcrypto}=require('node:crypto');
const WEB='crates/plurxd/src/web/';
const liveTvSource=fs.readFileSync(WEB+'pages/live-tv.js','utf8');
const measurementsSource=fs.readFileSync(WEB+'player/measurements.js','utf8');
function slice(source,start,end){
  const from=source.indexOf(start),to=source.indexOf(end,from+start.length);
  assert(from>=0&&to>from,start);return source.slice(from,to);
}
function environment(){
  const replies=[];
  const window={crypto:webcrypto,addEventListener:()=>{}};
  const context=vm.createContext({window,document:{addEventListener:()=>{},getElementById:()=>null},navigator:{userAgent:''},
    crypto:webcrypto,TextEncoder,TextDecoder,Uint8Array,Uint32Array,DataView,ArrayBuffer,Blob,URL,AbortController,AbortSignal,
    structuredClone,performance,setTimeout,clearTimeout,console,localStorage:{getItem:()=>null,setItem:()=>{}},Event:class{},
    AUTH_GENERATION:1,TOKEN:'token',ME:{id:1},API:'/api/v1',PLAYER:null,
    PlaybackPolicy:{parseStreamFailure:()=>null},logout:async()=>{},
    fetch:async(url,options)=>{const reply=replies.shift();if(!reply)return {ok:true,status:204,headers:{get:()=>null}};return reply(url,options);}});
  for(const name of ['wire','hash','store','recorder'])vm.runInContext(fs.readFileSync(WEB+'core/diagnostics-'+name+'.js','utf8'),context);
  vm.runInContext(fs.readFileSync(WEB+'core/api.js','utf8'),context);
  vm.runInContext(slice(liveTvSource,'async function liveTvRequest(','\nfunction liveTvMessage('),context);
  vm.runInContext(slice(measurementsSource,'function newAttempt(','\nfunction playbackContext('),context);
  vm.runInContext('var ATTEMPT_SEQ=0;',context);
  const refuse=(status,body,cause=null)=>replies.push(async()=>({ok:false,status,headers:{get:name=>name==='x-plurx-start-cause'?cause:null},
    text:async()=>typeof body==='string'?body:JSON.stringify(body),json:async()=>typeof body==='string'?JSON.parse(body):body}));
  const events=()=>{
    const captured=vm.runInContext('CinemaDiagnostics.freeze()',context).events;
    // Every event the report would carry passes the shared validator.
    const wire=vm.runInContext('CinemaDiagnosticWire',context);
    for(const event of captured)wire.event(JSON.stringify(event));
    return captured;
  };
  const requests=()=>events().filter(e=>e.domain==='network');
  return {context,replies,refuse,events,requests,run:code=>vm.runInContext(code,context)};
}

test('every movie-start request is classed as playback and Live TV as live_tv',()=>{
  const {run}=environment();
  const cases={
    '/files/7/decision?force=auto':'playback',
    '/files/7/hls/sessions':'playback',
    '/files/7/hls/continuous-sessions':'playback',
    '/files/7/hls/continuous-candidates':'playback',
    '/shared/libraries/abc/files/7/decision':'playback',
    '/shared/libraries/abc/files/7/hls/sessions':'playback',
    '/hls/0f0e/keepalive':'playback',
    '/sessions/5':'playback',
    '/stream/9/status':'playback',
    '/library-channels/abc/sessions':'playback',
    '/playback-handoffs':'playback',
    '/files/7/directory':'browse',
    '/library-channels/abc/resolve':'playback',
    '/library-channels/abc':'browse',
    '/live-tv/channels/7.1/sessions':'live_tv',
    '/live-tv/sessions/abc/keepalive':'live_tv',
    '/live-tv/starts/abc':'live_tv',
    '/files/7/analysis':'browse',
    '/files/7/preparation':'browse',
    '/libraries':'browse',
    '/auth/login':'auth','/me':'auth',
    '/settings/playback':'settings',
    '/diagnostics/reports':'diagnostics',
  };
  for(const [path,route] of Object.entries(cases))assert.equal(run(`diagnosticRouteFor(${JSON.stringify(path)})`),route,path);
});

test('a refused start keeps its cause from the closed list and nothing else',async()=>{
  for(const [sent,kept] of [['store_unavailable','store_unavailable'],['CANARY_PATH',undefined],[null,undefined]]){
    const f=environment();
    f.refuse(503,{code:'media_owner_transition',message:'reading /CANARY_PATH'},sent);
    await assert.rejects(f.run('api("/files/7/hls/sessions",{method:"POST",body:{}})'),e=>e.status===503);
    const [request]=f.requests();
    assert.equal(request.facts.code,'media_owner_transition');assert.equal(request.facts.start_cause,kept);
    assert(!JSON.stringify(f.events()).includes('CANARY'));
  }
});

test('a refused session create is recorded as playback with the server typed code',async()=>{
  const f=environment();
  f.refuse(409,{code:'hevc_configuration_unverified',message:'The HEVC configuration could not be verified'});
  await assert.rejects(f.run('api("/files/7/hls/sessions",{method:"POST",body:{}})'),e=>e.code==='hevc_configuration_unverified');
  const [request]=f.requests();
  assert.equal(request.kind,'request');
  assert.deepEqual({route:request.facts.route,method:request.facts.method,status:request.facts.status,code:request.facts.code},
    {route:'playback',method:'POST',status:409,code:'hevc_configuration_unverified'});
  assert(!JSON.stringify(f.events()).includes('could not be verified'),'the message is free text and stays out');
});

test('a refusal the list cannot name is unlisted and one with no typed code is untyped',async()=>{
  const f=environment();
  f.refuse(409,{code:'a_code_this_build_has_never_heard_of',message:'x'});
  f.refuse(502,'<html>CANARY_SECRET bad gateway</html>');
  f.refuse(500,{error:'legacy sentence'});
  for(let i=0;i<3;i++)await assert.rejects(f.run('api("/files/7/decision")'));
  assert.deepEqual(JSON.parse(JSON.stringify(f.requests().map(e=>[e.facts.route,e.facts.status,e.facts.code]))),
    [['playback',409,'unlisted'],['playback',502,'untyped'],['playback',500,'untyped']]);
  assert(!JSON.stringify(f.events()).includes('CANARY'));
});

test('successful requests carry no code and an expired sign-in names session_expired',async()=>{
  const f=environment();
  f.replies.push(async()=>({ok:true,status:200,headers:{get:()=>null},json:async()=>({})}));
  await f.run('api("/files/7/decision")');
  f.refuse(401,{code:'session_expired',message:'Signed out after 90 days of inactivity'});
  await assert.rejects(f.run('api("/libraries")'));
  const [ok,expired]=f.requests();
  assert.equal(ok.facts.status,200);assert(!('code' in ok.facts));
  assert.deepEqual([expired.facts.route,expired.facts.status,expired.facts.code],['browse',401,'session_expired']);
});

test('Live TV requests are recorded as live_tv with the typed code, and an unanswered one as a network error',async()=>{
  const f=environment();
  f.refuse(503,{code:'drm_unsupported',message:'This channel is encrypted',retry:false});
  await assert.rejects(f.run('liveTvRequest("/live-tv/channels/7.1/sessions","POST",45000,true,false,{})'),e=>e.code==='drm_unsupported');
  f.replies.push(async()=>({ok:true,status:200,headers:{get:()=>null},json:async()=>({state:'playing'})}));
  await f.run('liveTvRequest("/live-tv/sessions/abc/status","GET",15000)');
  f.replies.push(async()=>{throw new TypeError('Failed to fetch');});
  await assert.rejects(f.run('liveTvRequest("/live-tv/sessions/abc/keepalive","PUT",15000)'));
  const [refused,status,lost]=f.requests();
  assert.deepEqual([refused.kind,refused.facts.route,refused.facts.method,refused.facts.status,refused.facts.code],
    ['request','live_tv','POST',503,'drm_unsupported']);
  assert.deepEqual([status.facts.route,status.facts.status,'code' in status.facts],['live_tv',200,false]);
  assert.deepEqual([lost.kind,lost.facts.route,lost.facts.method,lost.facts.failure],['error','live_tv','PUT','browser_network']);
});

test('a Live TV answer that settles after a sign-out is not recorded',async()=>{
  const f=environment();
  f.replies.push(async()=>{f.run('AUTH_GENERATION=2');return {ok:false,status:503,headers:{get:()=>null},json:async()=>({code:'drm_unsupported'})};});
  await assert.rejects(f.run('liveTvRequest("/live-tv/channels/7.1/sessions","POST",45000,true,false,{})'));
  f.replies.push(async()=>{f.run('AUTH_GENERATION=3');throw new TypeError('Failed to fetch');});
  await assert.rejects(f.run('liveTvRequest("/live-tv/sessions/abc/keepalive","PUT",15000)'));
  assert.equal(f.requests().length,0);
});

test('a refusal whose body settles after a sign-out is not recorded',async()=>{
  for(const status of [401,503]){
    const f=environment();
    f.replies.push(async()=>({ok:false,status,headers:{get:()=>null},
      text:async()=>{f.run('AUTH_GENERATION=2');return JSON.stringify({code:'startup_timeout',message:'x'});}}));
    await assert.rejects(f.run('api("/files/7/hls/sessions",{method:"POST",body:{}})'));
    assert.equal(f.requests().length,0,String(status));
  }
  // The `/me` probe of a kept session ends it before the outer refusal is read.
  const f=environment();
  f.run('logout=async()=>{AUTH_GENERATION++;}');
  f.refuse(401,{code:'cluster_unavailable',message:'x'});f.refuse(401,{code:'session_expired',message:'x'});
  await assert.rejects(f.run('api("/cluster/status",{keepSessionOn401:true})'));
  assert.deepEqual([...f.requests()].map(e=>e.facts.route),['auth'],'only the probe, sent and answered under its own sign-in');
});

test('a change refused while the old stream is attached leaves no stale owner',()=>{
  const f=environment();
  f.run('PLAYER={method:"transcode",fileId:7,sessionId:null,mediaAttachment:{id:1}};CinemaDiagnostics.attach(PLAYER.mediaAttachment,AUTH_GENERATION);newAttempt("quality");');
  // Opening another title fences the attachment (decode-tiers.js).
  f.run('PLAYER.mediaAttachment=null;clientLog({level:"error",event:"stream_refused",attempt:PLAYER.attemptId,session:null})');
  assert.equal(f.events().filter(e=>e.domain==='playback').length,0);
});

test('a start that fails before media attaches still records a failed playback event',()=>{
  const f=environment();
  f.run('PLAYER={method:"transcode",fileId:7,sessionId:null,mediaAttachment:null};newAttempt("cold-start");');
  f.run('clientLog({level:"error",event:"stream_refused",detail:"hevc_configuration_unverified",attempt:PLAYER.attemptId,session:null})');
  const failed=f.events().filter(e=>e.domain==='playback');
  assert.equal(failed.length,1);
  assert.deepEqual([failed[0].kind,failed[0].facts.state,failed[0].facts.mode],['error','failed','transcode']);
});

test('a late failure from a superseded attempt or another sign-in does not mark the current start failed',()=>{
  const f=environment();
  f.run('PLAYER={method:"transcode",fileId:7,sessionId:null,mediaAttachment:null};newAttempt("cold-start");var OLD=PLAYER.attemptId;newAttempt("resume");');
  f.run('clientLog({level:"error",event:"stream_refused",attempt:OLD,session:null})');
  f.run('AUTH_GENERATION=2;clientLog({level:"error",event:"stream_refused",attempt:PLAYER.attemptId,session:null})');
  assert.equal(f.events().filter(e=>e.domain==='playback').length,0);
});

test('once media attaches the attempt no longer owns events, so a fenced attachment stays fenced',()=>{
  const f=environment();
  const margin=fs.readFileSync(WEB+'player/decode-margin.js','utf8');
  // The production retirement line, not a copy of it.
  assert.match(margin,/CinemaDiagnostics\?\.attach\(token,AUTH_GENERATION\);\}catch\(_\)\{\}\n(?:\s*\/\/.*\n)*\s*p\.diagnosticAttempt=null;/);
  f.run('PLAYER={method:"transcode",fileId:7,sessionId:null,mediaAttachment:null};newAttempt("cold-start");');
  f.run('PLAYER.mediaAttachment={id:1};CinemaDiagnostics.attach(PLAYER.mediaAttachment,AUTH_GENERATION);PLAYER.diagnosticAttempt=null;');
  f.run('PLAYER.mediaAttachment=null;clientLog({level:"error",event:"stream_refused",attempt:PLAYER.attemptId,session:null})');
  assert.equal(f.events().filter(e=>e.domain==='playback').length,0);
});

test('report requests both retry sessions and falls back once on a legacy server',async()=>{
  const source=fs.readFileSync(WEB+'pages/diagnostics.js','utf8');
  const requests=[],label=n=>'s-'+String(n).repeat(64);
  const context=vm.createContext({AbortController,performance,setTimeout,clearTimeout,
    diagnosticCurrent:()=>true,diagnosticCoverage:()=>{},CinemaDiagnosticWire:{version:'v1'},
    api:async(path,options)=>{
      if(options.method==='POST'){
        requests.push(options.body);
        if(requests.length===1)throw Object.assign(new Error('legacy'),{status:400});
        return {id:'job'};
      }
      return {state:'complete',events:[],version:'v1'};
    }});
  vm.runInContext(slice(source,'function diagnosticSnapshot(', 'async function diagnosticBundle('),context);
  const run={token:'member',controller:new AbortController(),capture:{
    captured_at:'2026-12-29T16:54:00Z',mode:'reproduction',window_ms:720000,
    events:[0,1,2,3,4,5,6,7,8,9,7].map(n=>({facts:{correlation:label(n)}})).concat({facts:{correlation:'private'}})
  }};
  await context.diagnosticSnapshot(run);
  assert.equal(requests.length,2);
  assert.equal(requests[0].incident_at_ms,Date.parse(run.capture.captured_at)+120000);
  assert.equal(requests[0].include_terminal_cause,true);
  assert.equal(requests[0].correlation,label(7));
  assert.deepEqual(Array.from(requests[0].related),[9,8,6,5,4,3,2].map(label));
  assert.equal(requests[1].correlation,label(7));
  assert(!('related' in requests[1]));
  assert(!('include_terminal_cause' in requests[1]));
  assert.equal(run.server.state,'complete');
});
