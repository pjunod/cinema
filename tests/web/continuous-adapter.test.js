"use strict";
const {test}=require('node:test'),assert=require('node:assert/strict');
const fs=require('node:fs'),vm=require('node:vm');
const {webcrypto,createHash}=require('node:crypto');
const {init,media}=require('./continuous-media.fixture.js');
const digest=bytes=>createHash('sha256').update(bytes).digest('hex');
const copy=value=>JSON.parse(JSON.stringify(value));
const uuid=n=>`00000000-0000-4000-8000-${String(n).padStart(12,'0')}`;
const bytes=value=>value.buffer.slice(value.byteOffset,value.byteOffset+value.byteLength);
const pause=()=>new Promise(resolve=>setImmediate(resolve));
// WebCrypto digests settle on the libuv thread pool, not within a fixed number
// of event-loop turns; poll against a wall-clock bound instead.
async function waitFor(condition,ms=5000){
 const deadline=Date.now()+ms;
 for(;;){if(condition())return;if(Date.now()>deadline)break;await new Promise(resolve=>setTimeout(resolve,1));}
 assert.fail('expected protocol observation');
}
class BufferSurface {
 constructor(){this.listeners=[];this.updating=false;this.appends=0;this.removes=[];}
 addEventListener(type,handler,capture){this.listeners.push({type,handler,capture:!!capture});}
 appendBuffer(){if(this.updating)throw new Error('already updating');this.updating=true;this.appends++;}
 remove(from,through){if(this.updating)throw new Error('already updating');this.updating=true;this.removes.push([from,through]);}
 emit(type){if(type==='updateend')this.updating=false;
  for(const row of this.listeners.filter(row=>row.type===type).sort((a,b)=>Number(b.capture)-Number(a.capture)))row.handler();}
}
function fixture({holdScheduled=false,sharedAudio=false,startLevel=undefined,pendingCompanion=false,
 timescale=24000,segmentTicks=2002,segments=4,preparationMs=0,holdPrepare=null,holdAppend=null}={}){
 const sampleTicks=segmentTicks/2,firstInit=init(1,{timescale}),secondInit=init(1,{width:1920,height:1080,timescale});
 const firstMedia=media({start:0,sampleTicks}),secondMedia=media({start:0,sampleTicks,payload:Buffer.from([8,7,6,5,4,3,2,1])});
 const primary={candidate_id:'1'.repeat(32),rendition_id:'a'.repeat(64),init_id:digest(firstInit),width:1280,height:720,
  codec:'avc1.640032',timescale,frame_ticks:sampleTicks,segment_ticks:segmentTicks,peak_bps:1000000,playlist:`video/${'a'.repeat(64)}/index.m3u8`};
 const target={...primary,candidate_id:'2'.repeat(32),rendition_id:'b'.repeat(64),init_id:digest(secondInit),width:1920,height:1080,
  playlist:`video/${'b'.repeat(64)}/index.m3u8`};
 const audioInit=init(1,{type:'soun'}),audio={rendition_id:'d'.repeat(64),init_id:digest(audioInit),
  codec:'mp4a.40.2',timescale:48000,channels:2,peak_bps:192000,playlist:`audio/${'d'.repeat(64)}/index.m3u8`};
 const complete={version:1,mode:'autonomous_reserved',family_id:'c'.repeat(64),master:'master.m3u8',video:[primary,target],audio:sharedAudio?audio:null};
 // A v2 controlled family publishes its primary alone; the bootstrap-bound
 // companion's row arrives at revision 2 once that child has verified init.
 const family=pendingCompanion?{...complete,version:2,family_revision:1,mode:'controlled',video:[primary]}:complete;
 const extended={...family,family_revision:2,video:[primary,target]};
 const prefix=`/api/v1/hls/${uuid(1)}/`,bootstrap={generation:uuid(2),control_epoch:1,
  schedule_url:prefix+'quality-schedule',family_url:prefix+'quality-family',family,primary_candidate_id:primary.candidate_id,
  ...(pendingCompanion?{companion_candidate_id:target.candidate_id}:{})};
 const resources=new Map([[prefix+`video/${primary.rendition_id}/init/${primary.init_id}.mp4`,firstInit],
  [prefix+`video/${target.rendition_id}/init/${target.init_id}.mp4`,secondInit],
  [prefix+`video/${primary.rendition_id}/segment/0.m4s`,firstMedia],[prefix+`video/${target.rendition_id}/segment/0.m4s`,secondMedia]]);
 let frame=null,ledger=null,revision=0,releaseScheduled=null,refusePrepares=0,familyReads=0,releaseFamily=null;
 // One fake clock and one held Prepare stand in for a slow successor; the
 // exchange records any overlap of the attachment's serialized commands.
 let clock=0,active=0,overlapped=false,releasePrepare=null,releaseAppend=null;
 const requests=[],events={},surface=new BufferSurface();
 const video={src:'blob:test',currentTime:0,playbackRate:1,addEventListener(){},removeEventListener(){},videoWidth:1280,videoHeight:720,requestVideoFrameCallback(callback){frame=callback;return 1;},cancelVideoFrameCallback(){frame=null;}};
 const player={abr:{},qualityCandidates:[{id:primary.candidate_id,target_height:720},{id:target.candidate_id,target_height:1080}]};
 const Hls={Events:{MANIFEST_PARSED:'manifest',BUFFER_CREATED:'buffers',MEDIA_DETACHED:'detached',LEVELS_UPDATED:'levels'}};
 const context=vm.createContext({ArrayBuffer,Uint8Array,DataView,crypto:webcrypto,URL,location:{href:'http://localhost/'},
  Hls,performance:{now:()=>clock},CONTROL_CLIENT_ID:uuid(3),newRequestId:()=>uuid(4),setTimeout,clearTimeout,AbortController,TextDecoder});
 for(const path of ['video-frames.js','continuous-media.js','continuous-quality.js'])vm.runInContext(fs.readFileSync('crates/plurxd/src/web/player/'+path,'utf8'),context);
 // The shipped settlement owner the adapter calls on presentation.
 const directed=fs.readFileSync('crates/plurxd/src/web/player/directed-change.js','utf8');
 for(const name of ['settleContinuousDirectedChange','settleDirectedChange']){
  const begin=directed.indexOf(`\nfunction ${name}(`),end=directed.indexOf('\nfunction ',begin+1);
  vm.runInContext(directed.slice(begin,end),context);
 }
 const intervals=complete.video.flatMap((row,index)=>Array.from({length:segments},(_,ordinal)=>{
  const data=ordinal===0?(index?secondMedia:firstMedia):media({start:ordinal*segmentTicks,sampleTicks,
   payload:Buffer.from([ordinal,index,6,5,4,3,2,1])});
  resources.set(prefix+`video/${row.rendition_id}/segment/${ordinal}.m4s`,data);
  return {artifact_id:digest(data),rendition_id:row.rendition_id,timescale,
   from_tick:ordinal*segmentTicks,through_tick:(ordinal+1)*segmentTicks,byte_length:data.length};
 }));
 const audioIntervals=sharedAudio?Array.from({length:4},(_,ordinal)=>{
  const data=media({start:ordinal*4004+16,sampleTicks:2002,payload:Buffer.from([ordinal,9,6,5,4,3,2,1])});
  resources.set(prefix+`audio/${audio.rendition_id}/segment/${ordinal}.m4s`,data);
  return {artifact_id:digest(data),rendition_id:audio.rendition_id,timescale:48000,
   from_tick:ordinal*4004+16,through_tick:(ordinal+1)*4004+16,byte_length:data.length};
 }):[];
 if(sharedAudio)resources.set(prefix+`audio/${audio.rendition_id}/init/${audio.init_id}.mp4`,audioInit);
 const exchange=async(url,request)=>{
  if(url===bootstrap.family_url){
   familyReads++;await new Promise(resolve=>releaseFamily=resolve);return copy(extended);
  }
  if(++active>1)overlapped=true;
  try{return await answer(request);}finally{active--;}
 };
 const answer=async request=>{
  requests.push(copy(request));
  if(!ledger)ledger={version:1,generation:request.generation,control_epoch:request.control_epoch,attachment:copy(request.attachment),
   latest_intent_revision:0,accepted_sequence:0,transactions:[]};
  const command=request.transition;let transaction,receipt=null;
  // An owner refusal (e.g. transaction Capacity) applies nothing.
  if(command?.operation.kind==='prepare'&&refusePrepares>0){
   refusePrepares--;throw Object.assign(new Error('Continuous quality request refused (409)'),{status:409});
  }
  if(command){
   transaction=ledger.transactions.find(row=>row.transaction_id===command.transaction_id);
   const operation=command.operation;
   if(operation.kind==='prepare'&&holdPrepare?.(operation)){
    holdPrepare=null;await new Promise(resolve=>releasePrepare=resolve);
   }
   if(operation.kind==='prepare'){
    ledger.transactions.forEach(row=>row.intent_superseded=true);
    transaction={transaction_id:command.transaction_id,intent_revision:operation.intent_revision,target_rendition_id:operation.target_rendition_id,
     state:'ready',intent_superseded:false,cancel_requested:false,ready:copy(intervals.filter(row=>row.rendition_id===operation.target_rendition_id
      &&row.from_tick>=request.frontier.through_tick).slice(0,2)),
     reserved:[],appended:[],ever_appended:false,disposed:[],first_presented_tick:null,first_presented_at_ms:null};
    ledger.transactions.push(transaction);ledger.latest_intent_revision=operation.intent_revision;
   }else if(operation.kind==='scheduled'){
    if(holdScheduled)await new Promise(resolve=>releaseScheduled=()=>{holdScheduled=false;resolve();});
    transaction.reserved.push(...copy(operation.intervals));transaction.state='scheduled';
   }else if(operation.kind==='appended'){
    if(holdAppend?.(operation))await new Promise(resolve=>releaseAppend=resolve);
    transaction.appended.push(...copy(operation.intervals));transaction.ever_appended=true;transaction.state='appended';
   }else if(operation.kind==='presented'){
    transaction.first_presented_tick=operation.film_tick;transaction.first_presented_at_ms=operation.observed_at_ms;transaction.state='presented';
   }else if(operation.kind==='cancel_unappended')transaction.cancel_requested=true;
   else if(operation.kind==='disposed'){
    transaction.reserved=transaction.reserved.filter(row=>!operation.artifacts.includes(row.artifact_id));
    transaction.appended=transaction.appended.filter(row=>!operation.artifacts.includes(row.artifact_id));
    transaction.disposed.push(...operation.artifacts);if(transaction.ever_appended&&!transaction.reserved.length)transaction.state='disposed';
   }
   ledger.accepted_sequence=command.sequence;
   receipt={version:1,generation:request.generation,control_epoch:request.control_epoch,attachment:copy(request.attachment),
    accepted_sequence:command.sequence,transaction:copy(transaction)};
  }
  if(request.window){
   transaction=ledger.transactions.find(row=>row.transaction_id===request.window.transaction_id);
   transaction.ready=copy(intervals.filter(row=>row.rendition_id===transaction.target_rendition_id
    &&row.from_tick>=request.window.frontier.through_tick).slice(0,2));
  }
  if(sharedAudio&&transaction){
   ledger.shared_audio_rendition_id=audio.rendition_id;ledger.shared_audio_reserved??=[];
   for(const pin of audioIntervals.filter(row=>transaction.ready.some(video=>row.from_tick<video.through_tick*2
    &&row.through_tick>video.from_tick*2)))if(!ledger.shared_audio_reserved.some(old=>old.artifact_id===pin.artifact_id)){
     ledger.shared_audio_reserved.push(copy(pin));}
  }
  return {version:1,generation:request.generation,control_epoch:request.control_epoch,attachment:copy(request.attachment),revision:++revision,
   receipt,ledger:copy(ledger)};
 };
 const adapter=context.continuousQualityAdapter(player,video,{current:()=>true},bootstrap,exchange,preparationMs);player.continuousQuality=adapter;
 class Attrs {constructor(values){Object.assign(this,values);}}
 class Level {constructor({attrs,url}){this.attrs=attrs;this.url=[url];}}
 const hls={levels:family.video.map(row=>new Level({attrs:new Attrs({}),url:'http://localhost'+prefix+row.playlist})),loadLevel:-1,startLevel,
  trigger(event,data){if(event===Hls.Events.LEVELS_UPDATED)this.levels=data.levels;},
  on(event,callback){events[event]=callback;},stopLoad(){this.stopped=(this.stopped||0)+1;},startLoad(){this.startedLevel=this.startLevel??this.loadLevel;},emit(event,data){events[event]?.(event,data);}};
 adapter.bind(hls,0);hls.emit('manifest');hls.emit('buffers',{tracks:{video:{buffer:surface}}});
 class BaseLoader {
  constructor(){this.stats={};}
  load(ctx,config,callbacks){callbacks.onProgress?.({},ctx,bytes(resources.get(ctx.url)),{});callbacks.onSuccess({data:bytes(resources.get(ctx.url))},{},ctx,{});}
  abort(){}destroy(){}
 }
 const Loader=adapter.loader(BaseLoader);
 const load=(url,{progress=()=>{}}={})=>new Promise((resolve,reject)=>{
  new Loader({}).load({url},{},{onProgress:progress,onSuccess:response=>resolve(response.data),onError:error=>reject(new Error(error.text))});
 });
 return {context,resource:url=>bytes(resources.get(url)),adapter,player,video,surface,hls,requests,load,intervals,advance:ms=>{clock+=ms;},overlapped:()=>overlapped,
  releaseAppend:()=>releaseAppend?.(),releasePrepare:()=>releasePrepare?.(),familyReads:()=>familyReads,releaseFamily:()=>releaseFamily?.(),prefix,refusePrepares:count=>{refusePrepares=count;},primary,target,audio,audioIntervals,firstInit,firstMedia,secondInit,secondMedia,
  releaseScheduled:()=>releaseScheduled?.(),present(time,width=1280,height=720){const callback=frame;frame=null;callback?.(0,{mediaTime:time,width,height});}};
}
test('fragment data remains private until exact scheduling acknowledges it',async()=>{
 const f=fixture({holdScheduled:true});await f.load(f.prefix+`video/${f.primary.rendition_id}/init/${f.primary.init_id}.mp4`);
 let released=false,progress=false;
 const loading=f.load(f.prefix+`video/${f.primary.rendition_id}/segment/0.m4s`,{progress:()=>progress=true}).then(()=>released=true);
 await waitFor(()=>f.requests.some(row=>row.transition?.operation.kind==='scheduled'));
 assert.equal(released,false);assert.equal(progress,false);f.releaseScheduled();await loading;assert.equal(released,true);
});
test('a pending companion discovery never holds the incumbent fragment authorization',async()=>{
 const f=fixture({pendingCompanion:true});
 await f.load(f.prefix+`video/${f.primary.rendition_id}/init/${f.primary.init_id}.mp4`);
 const choice=f.adapter.choose(f.target.candidate_id,()=>true,{deadlineMs:60000});
 await waitFor(()=>f.familyReads()===1);
 // The companion's row is still pending. The incumbent keeps streaming.
 await Promise.race([f.load(f.prefix+`video/${f.primary.rendition_id}/segment/0.m4s`),
  new Promise((_,reject)=>setTimeout(()=>reject(new Error('incumbent fragment held behind discovery')),2000))]);
 f.releaseFamily();
 assert.equal(await choice,'continuous');
 assert.equal(f.hls.loadLevel,1);assert.deepEqual(f.surface.removes,[]);
});
test('pending companion discovery proceeds while incumbent media work holds the queue',async()=>{
 const f=fixture({pendingCompanion:true,holdScheduled:true});
 await f.load(f.prefix+`video/${f.primary.rendition_id}/init/${f.primary.init_id}.mp4`);
 const loading=f.load(f.prefix+`video/${f.primary.rendition_id}/segment/0.m4s`);
 await waitFor(()=>f.requests.some(row=>row.transition?.operation.kind==='scheduled'));
 let live=true;
 const choice=f.adapter.choose(f.target.candidate_id,()=>live,{deadlineMs:60000});
 await waitFor(()=>f.familyReads()===1);f.releaseFamily();await pause();
 // A choice superseded while it queues keeps the existing supersession
 // contract: the incumbent is restored and the choice reports superseded.
 live=false;f.releaseScheduled();await loading;
 assert.equal(await choice,'superseded');
 assert.equal(f.hls.loadLevel,0,'the incumbent level is retained');
});
test('completed appends and decoded frames own separate receipts',async()=>{
 const f=fixture();const initBytes=await f.load(f.prefix+`video/${f.primary.rendition_id}/init/${f.primary.init_id}.mp4`);
 const fragment=await f.load(f.prefix+`video/${f.primary.rendition_id}/segment/0.m4s`);
 f.surface.appendBuffer(initBytes);f.surface.emit('updateend');f.surface.appendBuffer(fragment);
 f.present(1001/24000);await pause();assert.equal(f.requests.some(row=>row.transition?.operation.kind==='appended'),false);
 f.surface.emit('updateend');await waitFor(()=>f.requests.some(row=>row.transition?.operation.kind==='appended'));
 assert.equal(f.requests.some(row=>row.transition?.operation.kind==='presented'),false);
 f.present(1001/24000);await waitFor(()=>f.requests.some(row=>row.transition?.operation.kind==='presented'));
 await waitFor(()=>!!f.player.continuousQualityPresented);assert.equal(f.player.continuousQualityPresented.film_tick,1001);
});
test('failed append completion cannot manufacture appended facts',async()=>{
 const f=fixture();const initBytes=await f.load(f.prefix+`video/${f.primary.rendition_id}/init/${f.primary.init_id}.mp4`);
 const fragment=await f.load(f.prefix+`video/${f.primary.rendition_id}/segment/0.m4s`);
 f.surface.appendBuffer(initBytes);f.surface.emit('updateend');f.surface.appendBuffer(fragment);
 f.surface.emit('error');f.surface.emit('updateend');await pause();await pause();
 assert.equal(f.requests.some(row=>row.transition?.operation.kind==='appended'),false);
});
test('optional quality selection preserves the media element and does not remove buffers',async()=>{
 const f=fixture();await f.load(f.prefix+`video/${f.primary.rendition_id}/init/${f.primary.init_id}.mp4`);
 await f.load(f.prefix+`video/${f.primary.rendition_id}/segment/0.m4s`);
 const controller=f.player.continuousQuality;
 assert.equal(await f.adapter.choose(f.target.candidate_id),'continuous');
 assert.equal(f.player.continuousQuality,controller);assert.equal(f.hls.loadLevel,1);assert.deepEqual(f.surface.removes,[]);
 assert.equal(f.player.qualityCandidateId,undefined,'selection is not delivered quality');
});
test('live MediaSource transfer cannot settle disposal',async()=>{
 const f=fixture();await f.load(f.prefix+`video/${f.primary.rendition_id}/init/${f.primary.init_id}.mp4`);
 await f.load(f.prefix+`video/${f.primary.rendition_id}/segment/0.m4s`);
 await assert.rejects(f.adapter.detached(),/detach receipt/);
 f.hls.emit('detached',{transferMedia:true});await pause();assert.equal(f.requests.some(row=>row.transition?.operation.kind==='disposed'),false);
 f.hls.emit('detached',{});await waitFor(()=>f.requests.some(row=>row.transition?.operation.kind==='disposed'));
});

test('a refused Prepare never becomes the attachment owner at startup',async()=>{
 const f=fixture();const prefix=f.prefix+`video/${f.primary.rendition_id}/`;
 await f.load(prefix+`init/${f.primary.init_id}.mp4`);
 f.refusePrepares(1);
 await assert.rejects(f.load(prefix+'segment/0.m4s'),/refused \(409\)/);
 assert.equal(f.adapter.protocol.ledger.transactions.length,0,'the refusal applied nothing');
 // The hls.js retry of the same fragment prepares afresh; it does not name an
 // identity the ledger never accepted.
 await f.load(prefix+'segment/0.m4s');
 assert.equal(f.adapter.protocol.ledger.transactions.length,1);
});
test('a refused quality Prepare and refused restore keep the incumbent owner loading',async()=>{
 const f=fixture();const prefix=f.prefix+`video/${f.primary.rendition_id}/`;
 await f.load(prefix+`init/${f.primary.init_id}.mp4`);await f.load(prefix+'segment/0.m4s');
 const owner=f.adapter.protocol.ledger.transactions[0].transaction_id;
 f.refusePrepares(2); // the target Prepare and the incumbent restore both refused
 assert.equal(await f.adapter.choose(f.target.candidate_id),'retained_current');
 assert.equal(f.adapter.wanted.rendition_id,f.primary.rendition_id);
 assert.deepEqual(f.adapter.protocol.ledger.transactions.map(row=>row.transaction_id),[owner]);
 // Later incumbent fragments beyond the reserved window still reserve under
 // the accepted owner instead of failing locally as superseded.
 await f.load(prefix+'segment/2.m4s');await f.load(prefix+'segment/3.m4s');
 const scheduled=f.requests.filter(row=>row.transition?.operation.kind==='scheduled');
 assert.ok(scheduled.length>=2);assert.ok(scheduled.every(row=>row.transition.transaction_id===owner));
});
test('a re-Prepare of the chosen target settles the choice when its rendition is presented',async()=>{
 const f=fixture();const primary=f.prefix+`video/${f.primary.rendition_id}/`,target=f.prefix+`video/${f.target.rendition_id}/`;
 f.surface.appendBuffer(await f.load(primary+`init/${f.primary.init_id}.mp4`));f.surface.emit('updateend');
 f.surface.appendBuffer(await f.load(primary+'segment/0.m4s'));f.surface.emit('updateend');
 assert.equal(await f.adapter.choose(f.target.candidate_id),'continuous');
 const ledger=f.adapter.protocol.ledger,chosen=ledger.transactions.find(row=>row.intent_revision===ledger.latest_intent_revision);
 f.player.directedChange={settled:false,outcome:'continuous',continuousCandidateId:f.target.candidate_id,
  continuousTransactionId:chosen.transaction_id,autoMove:null};
 f.surface.appendBuffer(await f.load(target+`init/${f.target.init_id}.mp4`));f.surface.emit('updateend');
 f.surface.appendBuffer(await f.load(target+'segment/0.m4s'));f.surface.emit('updateend');
 await waitFor(()=>f.requests.some(row=>row.transition?.operation.kind==='appended'&&row.transition.transaction_id===chosen.transaction_id));
 // An independent removal disposes the target interval; reloading it makes
 // the adapter re-Prepare the unchanged target under a new transaction.
 f.surface.remove(0,2002/24000);f.surface.emit('updateend');
 f.surface.appendBuffer(await f.load(target+'segment/0.m4s'));f.surface.emit('updateend');
 const successor=f.adapter.protocol.ledger.transactions.at(-1);
 assert.notEqual(successor.transaction_id,chosen.transaction_id);
 assert.equal(successor.target_rendition_id,f.target.rendition_id);
 await waitFor(()=>{f.present(1001/24000,1920,1080);return f.player.directedChange.settled;});
 assert.equal(f.player.directedChange.outcome,'committed','presentation of the chosen rendition settles the choice');
 f.hls.emit('detached',{});await pause();
});
test('rolling appends batch actual facts and present each transaction once',async()=>{
 const f=fixture();const prefix=f.prefix+`video/${f.primary.rendition_id}/`;
 const firstInit=await f.load(prefix+`init/${f.primary.init_id}.mp4`);
 f.surface.appendBuffer(firstInit);f.surface.emit('updateend');
 for(let ordinal=0;ordinal<3;ordinal++){
  const fragment=await f.load(prefix+`segment/${ordinal}.m4s`);
  f.surface.appendBuffer(fragment);f.surface.emit('updateend');
  if(ordinal===0)await waitFor(()=>f.requests.some(row=>row.transition?.operation.kind==='appended'));
  // requestVideoFrameCallback fires on every displayed frame. Completed
  // append facts resolve asynchronously (SHA-256), so a frame displayed
  // before they settle is matched by a later callback, not dropped forever.
  await waitFor(()=>{f.present((ordinal*2002+1001)/24000);
   return f.player.continuousQualityPresented?.film_tick===ordinal*2002+1001;});
 }
 const commands=f.requests.filter(row=>row.transition).map(row=>row.transition.operation);
 assert.equal(commands.filter(row=>row.kind==='presented').length,1);
 assert.deepEqual(commands.filter(row=>row.kind==='appended').map(row=>row.intervals.length),[1,2]);
});
test('reloading an actually removed artifact flushes disposal before a fresh reservation',async()=>{
 const f=fixture();const prefix=f.prefix+`video/${f.primary.rendition_id}/`;
 const firstInit=await f.load(prefix+`init/${f.primary.init_id}.mp4`),fragment=await f.load(prefix+'segment/0.m4s');
 f.surface.appendBuffer(firstInit);f.surface.emit('updateend');f.surface.appendBuffer(fragment);f.surface.emit('updateend');
 await waitFor(()=>f.requests.some(row=>row.transition?.operation.kind==='appended'));
 f.surface.remove(0,2002/24000);f.surface.emit('updateend');
 await f.load(prefix+'segment/0.m4s');
 const kinds=f.requests.filter(row=>row.transition).map(row=>row.transition.operation.kind);
 const disposed=kinds.indexOf('disposed');assert.ok(disposed>0);
 assert.equal(kinds[disposed+1],'prepare');assert.equal(kinds[disposed+2],'scheduled');
 f.hls.emit('detached',{});await pause();
});


test('controlled metadata keeps the same strict immutable family contract',()=>{
 const source=fixture().adapter.family;
 const context=vm.createContext({AbortController,TextDecoder,setTimeout,clearTimeout});
 vm.runInContext(fs.readFileSync('crates/plurxd/src/web/player/continuous-quality.js','utf8'),context);
 assert.equal(context.continuousQualityFamily({...source,mode:'controlled'}),true);
 assert.equal(context.continuousQualityFamily({...source,mode:'autonomous_reserved'}),true);
 assert.equal(context.continuousQualityFamily({...source,mode:'unbounded'}),false);
 const invalid=copy(source);invalid.mode='controlled';invalid.video[1].init_id='unverified';
 assert.equal(context.continuousQualityFamily(invalid),false);
});


test('fragment loader destruction stays silent across hls abort re-entry',()=>{
 const f=fixture();let aborts=0,destroys=0,callbacks;let loader;
 class Base {
  constructor(){this.stats={};}
  load(ctx,config,handlers){callbacks=handlers;}
  abort(){aborts++;callbacks.onAbort();}
  destroy(){destroys++;}
 }
 const Loader=f.adapter.loader(Base);loader=new Loader({});
 loader.load({url:f.prefix+'pending'}, {}, {onAbort(){loader.destroy();}});
 loader.abort();loader.abort();loader.destroy();
 assert.equal(aborts,1);assert.equal(destroys,1);
 loader=new Loader({});loader.load({url:f.prefix+'completed'}, {}, {onAbort(){assert.fail('destroy must not emit abort');}});
 loader.destroy();loader.destroy();loader.abort();
 assert.equal(aborts,1);assert.equal(destroys,2);
});


test('aborted outgoing fragment callbacks cannot authorize after a quality switch',async()=>{
 const f=fixture();await f.load(f.prefix+`video/${f.primary.rendition_id}/init/${f.primary.init_id}.mp4`);
 let callbacks,ctx,loader,aborts=0;
 class Base {
  constructor(){this.stats={};}
  load(context,config,handlers){ctx=context;callbacks=handlers;}
  abort(){aborts++;callbacks.onAbort();}
  destroy(){}
 }
 const Loader=f.adapter.loader(Base);loader=new Loader({});
 loader.load({url:f.prefix+`video/${f.primary.rendition_id}/segment/0.m4s`},{},{
  onAbort(){assert.equal(f.hls.loadLevel,1,'future level is selected before abort notification');loader.destroy();},
  onSuccess(){assert.fail('outgoing payload must stay private');},
  onError(){assert.fail('an aborted outgoing payload must not fail the current stream');},
 });
 assert.equal(await f.adapter.choose(f.target.candidate_id),'continuous');assert.equal(aborts,1);
 const count=f.requests.length;callbacks.onSuccess({data:bytes(f.firstMedia)},{},ctx,{});
 await pause();await pause();assert.equal(f.requests.length,count);
 assert.equal(f.player.continuousQualityObservation,undefined);
});


test('AAC just beyond a video boundary reserves a forward owner window',async()=>{
 const f=fixture({sharedAudio:true});
 await f.load(f.prefix+`video/${f.primary.rendition_id}/init/${f.primary.init_id}.mp4`);
 await f.load(f.prefix+`audio/${f.audio.rendition_id}/init/${f.audio.init_id}.mp4`);
 await f.load(f.prefix+`video/${f.primary.rendition_id}/segment/0.m4s`);
 assert.equal(f.adapter.protocol.ledger.shared_audio_reserved.some(row=>row.artifact_id===f.audioIntervals[2].artifact_id),false);
 await f.load(f.prefix+`audio/${f.audio.rendition_id}/segment/2.m4s`);
 assert.equal(f.requests.find(row=>row.window)?.window.frontier.through_tick,4004);
 assert.equal(f.adapter.protocol.ledger.shared_audio_reserved.some(row=>row.artifact_id===f.audioIntervals[2].artifact_id),true);
 assert.equal(f.player.continuousQualityObservation,undefined);
});


test('completed network awaiting authorization still aborts the hls fragment state',async()=>{
 const f=fixture();await f.load(f.prefix+`video/${f.primary.rendition_id}/init/${f.primary.init_id}.mp4`);
 await f.load(f.prefix+`video/${f.primary.rendition_id}/segment/0.m4s`);
 let callbacks,ctx,loader,streamState='frag_loading',exposed=false;
 class FinishedNetwork {
  constructor(){this.stats={aborted:false,loading:{end:10}};}
  load(context,config,handlers){ctx=context;callbacks=handlers;}
  // A completed XHR abort does not set network stats. hls.js nevertheless
  // needs the wrapper's logical fragment abort to release FRAG_LOADING.
  abort(){callbacks.onAbort(this.stats,ctx);}
  destroy(){}
 }
 const Loader=f.adapter.loader(FinishedNetwork);loader=new Loader({});
 loader.load({url:f.prefix+`video/${f.primary.rendition_id}/segment/1.m4s`},{},{
  onAbort(stats){if(stats.aborted)streamState='idle';loader.destroy();},
  onSuccess(){exposed=true;},onError(){assert.fail('aborted authorization cannot fail the stream');},
 });
 const choosing=f.adapter.choose(f.target.candidate_id);
 // Pinned incumbent media at the splice waits for it; the splice retires it.
 callbacks.onSuccess({data:f.resource(ctx.url)},loader.stats,ctx,{});
 assert.equal(await choosing,'continuous');await pause();await pause();
 assert.equal(streamState,'idle');assert.equal(exposed,false);
 assert.equal(f.player.continuousQualityObservation,undefined);
});

test('continuous startup overrides a seeded start level with its reserved primary',()=>{
 // hls.js keeps an already seeded startLevel when loadLevel changes.
 const f=fixture({startLevel:1});
 assert.equal(f.hls.startLevel,0);
 assert.equal(f.hls.startedLevel,0);
 assert.equal(f.hls.loadLevel,0);
});
test('future loader resumes its retained quality rather than a stale startup level',async()=>{
 const f=fixture();
 assert.equal(await f.adapter.choose(f.target.candidate_id),'continuous');
 f.hls.startLoad();
 assert.equal(f.hls.startLevel,1);
 assert.equal(f.hls.startedLevel,1);
 assert.equal(f.hls.loadLevel,1);
 assert.equal(f.player.continuousQuality,f.adapter);
 assert.deepEqual(f.surface.removes,[]);
});

test('controlled HLS errors preserve Plurx quality authority',()=>{
 const source=fs.readFileSync('crates/plurxd/src/web/player/player.js','utf8');
 const begin=source.indexOf('function constructHls('),end=source.indexOf('\nfunction wireHlsObservers(',begin);
 assert.ok(begin>=0&&end>begin);
 const player={continuousQualityBootstrap:{},abr:{}};
 const adapter={loader:base=>base,bind(){}};
 class HlsFixture{
  static DefaultConfig={loader:class {}};
  constructor(config){this.config=config;}
  loadSource(){}attachMedia(){}
 }
 const construct=new Function('Hls','continuousQualityAdapter','PlaybackPolicy',
  'vodClientContract','createHlsStartupLoader','PLAYER','TOKEN','observeQualityResourceTimings',
  source.slice(begin,end)+';return constructHls;')(HlsFixture,()=>adapter,
   {HLS_STARTUP:{manifest_load_policy:{}},bandwidthSeedBps:()=>0},
   ()=>({fragLoadPolicy:{}}),base=>base,player,null,()=>{});
 const built=construct({player,playlistUrl:'/owned/master.m3u8',attachment:{}},
  {fwd:60,back:90}, {},990,()=>true);
 const VendoredHls=require('../../crates/plurxd/src/web/hls.min.js');
 let loaded=1,manual=1;
 const hls={config:built.config,levels:[0,1].map(()=>({loadError:0,fragmentError:0,
   codecSet:'avc1',audioCodec:'mp4a.40.2',attrs:{}})),minAutoLevel:0,maxAutoLevel:1,
  logger:{log(){},warn(){},info(){},debug(){},trace(){},error(){}},on(){},off(){},
  get loadLevel(){return loaded;},set loadLevel(value){loaded=value;manual=value;},
  get manualLevel(){return manual;},get autoLevelEnabled(){return manual===-1;}};
 const controller=new VendoredHls.DefaultConfig.errorController(hls);
 controller.getLevelSwitchAction({details:VendoredHls.ErrorDetails.FRAG_LOAD_ERROR,frag:{type:'main'}});
 assert.equal(hls.manualLevel,1,'a library retry must not replace the owned rung with library Auto');
});


test('continuous Auto costs are the declared link rate, not the publication ceiling',()=>{
 const context=vm.createContext({});
 vm.runInContext(fs.readFileSync('crates/plurxd/src/web/player/continuous-quality.js','utf8'),context);
 const row=(digit,height)=>({id:digit.repeat(32),recipe_digest:Array(32).fill(0),route:'encode',
  width:height===480?854:1280,height,target_height:height,peak_bps:null,decoder_compatible:true,sustainable:true});
 const raw=[row('1',480),row('2',720)];
 // The hardware run's family: per-object ceilings about four times each
 // rung's encoder cap.
 const family={video:[{candidate_id:raw[0].id,peak_bps:9281590,sustained_bps:3000000},
  {candidate_id:raw[1].id,peak_bps:17281590,sustained_bps:6000000}],
  audio:{peak_bps:518144,sustained_bps:128000}};
 assert.deepEqual(context.continuousQualityBoundCatalog(raw,family).map(row=>row.peak_bps),[3128000,6128000]);
 const legacy={video:family.video.map(({sustained_bps,...rest})=>rest),audio:{peak_bps:518144}};
 assert.deepEqual(context.continuousQualityBoundCatalog(raw,legacy).map(row=>row.peak_bps),[9799734,17799734]);
 const shape=(video,audio)=>({version:1,mode:'controlled',family_id:'a'.repeat(64),master:'master.m3u8',
  video:raw.map((candidate,index)=>({candidate_id:candidate.id,rendition_id:String(index+1).repeat(64),
   init_id:'c'.repeat(64),codec:'avc1.640032',width:candidate.width,height:candidate.height,timescale:24,
   frame_ticks:1,segment_ticks:48,peak_bps:1000000,...video,playlist:`video/${String(index+1).repeat(64)}/index.m3u8`})),
  audio:{rendition_id:'d'.repeat(64),init_id:'e'.repeat(64),codec:'mp4a.40.2',timescale:48000,channels:2,
   peak_bps:400000,...audio,playlist:`audio/${'d'.repeat(64)}/index.m3u8`}});
 assert.equal(context.continuousQualityFamily(shape({},{})),true);
 assert.equal(context.continuousQualityFamily(shape({sustained_bps:250000},{sustained_bps:128000})),true);
 assert.equal(context.continuousQualityFamily(shape({sustained_bps:1000001},{sustained_bps:128000})),false);
 assert.equal(context.continuousQualityFamily(shape({sustained_bps:250000},{sustained_bps:400001})),false);
 assert.equal(context.continuousQualityFamily(shape({sustained_bps:0},{})),false);
});

test('continuous Auto selection uses bound video and shared audio delivery budgets',()=>{
 const context=vm.createContext({});
 vm.runInContext(fs.readFileSync('crates/plurxd/src/web/player/continuous-quality.js','utf8'),context);
 const policy=require('../../crates/plurxd/src/web/playback-policy.js');
 const row=(digit,height,peak)=>({id:digit.repeat(32),recipe_digest:Array(32).fill(0),route:'encode',
  width:height===720?1280:1920,height,target_height:height,peak_bps:peak,
  decoder_compatible:true,sustainable:true});
 const raw=[row('1',720,6160000),row('2',1080,12160000)];
 const family={video:[{candidate_id:raw[0].id,peak_bps:17600000},
  {candidate_id:raw[1].id,peak_bps:33600000}],audio:{peak_bps:199734}};
 const bound=context.continuousQualityBoundCatalog(raw,family);
 const select=candidates=>policy.selectQualityCandidate({candidates,linkLimitBps:20000000});
 assert.equal(select(raw).id,raw[1].id);
 assert.equal(select(bound).id,raw[0].id);
 assert.equal(bound[0].peak_bps,17799734);
 assert.equal(bound[1].peak_bps,33799734);
 assert.equal(raw[0].peak_bps,6160000);
 assert.notEqual(bound[0],raw[0]);
 const unrelated={id:'3'.repeat(32),route:'original',peak_bps:5000000};
 assert.equal(context.continuousQualityBoundCatalog([unrelated],family)[0],unrelated);
 assert.equal(context.continuousQualityBoundCatalog(raw,null),raw);
 assert.throws(()=>context.continuousQualityBoundCatalog(raw,{...family,audio:{peak_bps:Number.MAX_SAFE_INTEGER}}),/budget shape/);
});

test('processed HDR10 Auto preference requires production proof, decoder and link admission',()=>{
 const policy=require('../../crates/plurxd/src/web/playback-policy.js');
 const original={id:'1'.repeat(32),recipe_digest:Array(32).fill(1),route:'remux',
  width:3840,height:2160,target_height:2160,grade:'hdr10',decoder_compatible:true,sustainable:true};
 const processed={...original,id:'2'.repeat(32),recipe_digest:Array(32).fill(2),route:'encode',
  width:1280,height:720,target_height:720,planned_codec:'hevc',processed_hdr10:true,peak_bps:3000000};
 const pick=row=>policy.selectQualityCandidate({candidates:[original,row],allowTrial:true});
 assert.equal(pick(processed).id,processed.id);
 assert.equal(pick({...processed,grade:'sdr'}).id,processed.id);
 assert.equal(pick({...processed,grade:'sdr'}).grade,'sdr');
 for(const refused of [{sustainable:false},{decoder_compatible:false},{planned_codec:'h264'},{grade:'unknown'}])
  assert.equal(pick({...processed,...refused}).id,original.id);
 assert.equal(policy.selectQualityCandidate({candidates:[original,processed],linkLimitBps:2000000}).id,original.id);
 assert.equal(policy.selectQualityCandidate({candidates:[original,{...processed,processed_hdr10:false}]}).id,original.id);
});

// The measured grid: 24 ticks per second, two-second segments, a switch asked
// right after start with only the first segments buffered.
const slow={timescale:24,segmentTicks:48,preparationMs:12000,holdPrepare:op=>op.target_rendition_id==='b'.repeat(64)};
async function startIncumbent(f,count){
 const prefix=f.prefix+`video/${f.primary.rendition_id}/`;
 f.surface.appendBuffer(await f.load(prefix+`init/${f.primary.init_id}.mp4`));f.surface.emit('updateend');
 for(let ordinal=0;ordinal<count;ordinal++){f.surface.appendBuffer(await f.load(prefix+`segment/${ordinal}.m4s`));f.surface.emit('updateend');}
 return prefix;
}
const transitions=f=>f.requests.filter(row=>row.transition);
const targetPrepares=f=>transitions(f).filter(row=>row.transition.operation.kind==='prepare'
 &&row.transition.operation.target_rendition_id===f.target.rendition_id);
test('a slow successor Prepare leaves the incumbent reserved through the splice and loading',async()=>{
 const f=fixture({...slow,segments:8});
 assert.equal(vm.runInContext('CONTINUOUS_QUALITY_PREPARATION_MS',f.context),12000,'the shipped preparation budget');
 const prefix=await startIncumbent(f,2);
 const choice=f.adapter.choose(f.target.candidate_id);
 await waitFor(()=>targetPrepares(f).length===1);
 // Splice B = playhead 0 + 12 s = tick 288, past the 96-tick frontier.
 assert.equal(targetPrepares(f)[0].frontier.through_tick,288);
 const reserved=f.adapter.protocol.ledger.transactions.flatMap(row=>row.reserved)
  .filter(row=>row.rendition_id===f.primary.rendition_id).map(row=>row.from_tick).sort((a,b)=>a-b);
 assert.deepEqual(reserved,[0,48,96,144,192,240],'the incumbent is reserved through B before the Prepare');
 const sent=f.requests.length;
 // Nine simulated seconds of Prepare: incumbent media up to B authorizes and
 // appends with no protocol command crossing the outstanding Prepare.
 for(let ordinal=2;ordinal<6;ordinal++){
  f.surface.appendBuffer(await f.load(prefix+`segment/${ordinal}.m4s`));f.surface.emit('updateend');
 }
 f.advance(9000);await pause();await pause();
 assert.equal(f.adapter.frontier,288);assert.equal(f.requests.length,sent);
 assert.equal(f.hls.loadLevel,0,'no level swap before ready');
 let beyond=false;f.load(prefix+'segment/6.m4s').then(()=>beyond=true,()=>beyond=true);
 await pause();await pause();assert.equal(beyond,false,'incumbent media past B waits for the splice');
 f.releasePrepare();
 assert.equal(await choice,'continuous');assert.equal(f.hls.loadLevel,1);
 assert.equal(f.adapter.wanted.rendition_id,f.target.rendition_id);
 await waitFor(()=>transitions(f).some(row=>row.transition.operation.kind==='appended'
  &&row.transition.operation.intervals.some(interval=>interval.from_tick===240)));
 const commands=transitions(f),prepared=commands.indexOf(targetPrepares(f)[0]);
 assert.ok(commands.slice(prepared+1).some(row=>row.transition.operation.kind==='appended'),'deferred facts flush after ready');
 assert.equal(f.overlapped(),false,'protocol exchanges never overlap');
 assert.deepEqual(commands.map(row=>row.transition.sequence),commands.map((row,index)=>index+1));
 assert.equal(beyond,false,'the splice retires the incumbent load past B');
});
test('an incumbent that cannot reserve the splice boundary keeps the current rung',async()=>{
 const f=fixture({...slow,holdPrepare:null,segments:4});
 const prefix=await startIncumbent(f,1);
 assert.equal(await f.adapter.choose(f.target.candidate_id),'retained_current');
 assert.equal(targetPrepares(f).length,0,'no Prepare splices into a gap');
 assert.equal(f.hls.loadLevel,0);assert.equal(f.adapter.wanted.rendition_id,f.primary.rendition_id);
 await f.load(prefix+'segment/2.m4s');await f.load(prefix+'segment/3.m4s');
});
test('a seek during a pending Prepare re-reserves the incumbent and splices at the new boundary',async()=>{
 const f=fixture({...slow,segments:10});
 const prefix=await startIncumbent(f,2);
 const choice=f.adapter.choose(f.target.candidate_id);
 await waitFor(()=>targetPrepares(f).length===1);
 f.video.currentTime=2;assert.equal(f.adapter.noteSeek(2),true);
 f.releasePrepare();
 assert.equal(await choice,'continuous');
 assert.deepEqual(targetPrepares(f).map(row=>row.frontier.through_tick),[288,336]);
 const first=targetPrepares(f)[0].transition.transaction_id;
 assert.ok(transitions(f).some(row=>row.transition.transaction_id===first&&row.transition.operation.kind==='cancel_unappended'));
 // Ready, but the incumbent has not reached B: it keeps loading until then.
 assert.equal(f.hls.loadLevel,0);
 for(let ordinal=2;ordinal<7;ordinal++)await f.load(prefix+`segment/${ordinal}.m4s`);
 assert.equal(f.hls.loadLevel,1);assert.equal(f.adapter.wanted.rendition_id,f.target.rendition_id);
 assert.equal(f.overlapped(),false);
});

test('reversing a ready splice gives the incumbent a presentable choice before the boundary',async()=>{
 const f=fixture({...slow,holdPrepare:null,segments:8});
 const prefix=await startIncumbent(f,2);
 assert.equal(await f.adapter.choose(f.target.candidate_id),'continuous');
 assert.equal(targetPrepares(f)[0].frontier.through_tick,288);
 assert.equal(f.adapter.frontier,96);
 assert.equal(await f.adapter.choose(f.primary.candidate_id),'continuous');
 const ledger=f.adapter.protocol.ledger,chosen=ledger.transactions.find(row=>row.intent_revision===ledger.latest_intent_revision);
 assert.equal(chosen.target_rendition_id,f.primary.rendition_id);
 assert.ok(chosen.reserved.some(row=>row.from_tick===96));
 f.player.directedChange={settled:false,outcome:'continuous',continuousCandidateId:f.primary.candidate_id,
  continuousTransactionId:f.adapter.transactionRoot(chosen.transaction_id),autoMove:null};
 f.surface.appendBuffer(await f.load(prefix+'segment/2.m4s'));f.surface.emit('updateend');
 await waitFor(()=>{f.present(4.5);return f.player.directedChange.settled;});
 assert.equal(f.player.directedChange.outcome,'committed');
 assert.equal(f.hls.loadLevel,0);
 assert.equal(f.overlapped(),false);
 f.hls.emit('detached',{});await pause();
});

test('a backward seek during the pre-splice append flush reserves the new destination',async()=>{
 const f=fixture({...slow,holdPrepare:null,segments:18,holdAppend:op=>op.intervals.some(row=>row.from_tick===528)});
 const prefix=await startIncumbent(f,0);
 f.video.currentTime=20;f.adapter.noteSeek(20);
 for(const ordinal of [10,11]){
  f.surface.appendBuffer(await f.load(prefix+`segment/${ordinal}.m4s`));f.surface.emit('updateend');
 }
 const choice=f.adapter.choose(f.target.candidate_id);
 await waitFor(()=>transitions(f).some(row=>row.transition.operation.kind==='appended'
  &&row.transition.operation.intervals.some(pin=>pin.from_tick===528)));
 f.video.currentTime=0;f.adapter.noteSeek(0);
 f.releaseAppend();
 assert.equal(await choice,'continuous');
 assert.deepEqual(targetPrepares(f).map(row=>row.frontier.through_tick),[288]);
 await f.load(prefix+'segment/0.m4s');
 assert.equal(f.overlapped(),false);
 f.hls.emit('detached',{});await pause();
});
