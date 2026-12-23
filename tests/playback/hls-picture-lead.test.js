"use strict";
const test=require("node:test"),assert=require("node:assert/strict");
const fs=require("node:fs"),path=require("node:path"),vm=require("node:vm");
const web=path.resolve(__dirname,"../../crates/plurxd/src/web/player");
const source=file=>fs.readFileSync(path.join(web,file),"utf8");
const playlist=lead=>`#EXTM3U\n#EXT-X-START:TIME-OFFSET=0\n${lead}#EXTINF:1.5,\nseg00000.m4s\n`;

test("the picture lead is read from the playlist hls.js kept",()=>{
  const ctx=vm.createContext({});
  vm.runInContext(source("prepared-replacement.js"),ctx);
  const read=m3u8=>ctx.hlsPictureLeadMs({m3u8});
  assert.equal(read(playlist("#PLURX-PICTURE-LEAD-MS:185\n")),185);
  assert.equal(read(playlist("#PLURX-PICTURE-LEAD-MS:185\r\n")),185);
  // An older server, a VOD playlist, and a session with nothing to correct.
  assert.equal(read(playlist("")),0);
  assert.equal(read(playlist("#PLURX-PICTURE-LEAD-MS:-5\n")),0);
  assert.equal(ctx.hlsPictureLeadMs(undefined),0);
});

test("a prepared successor moves its hls.js zero once and commits the offered origin",()=>{
  const handlers={};
  class Hls{
    static Events={MANIFEST_PARSED:"manifest",ERROR:"error",LEVEL_LOADED:"level",BUFFER_APPENDED:"append"};
    on(name,fn){(handlers[name]??=[]).push(fn);} loadSource(){} attachMedia(){}
  }
  const video=()=>Object.assign(new EventTarget(),{currentTime:0,buffered:{length:0},play(){return Promise.resolve();}});
  const incumbent=video(),spare=video();
  const state={mediaOriginMs:4500,offeredOriginMs:4500,startAtSec:0,playlistUrl:"next.m3u8",incumbentElement:incumbent};
  const player={prepared:state,offset:0};
  const ctx=vm.createContext({Hls,PLAYER:player,TOKEN:null,performance:{now:()=>0},setTimeout(){},clearTimeout(){},
    document:{getElementById:()=>incumbent},PlaybackPolicy:{bandwidthSeedBps:()=>0},
    observeQualityResourceTimings(){},bufferTargets:()=>({fwd:20,back:10}),bufferRunway:()=>0,
    vodClientContract:()=>({}),playbackOwnsAttachedMedia:()=>true});
  vm.runInContext(source("prepared-replacement.js"),ctx);
  ctx.preparedVideoElement=()=>spare;
  ctx.preparedHlsAttach(player,state,spare);
  const loaded={details:{m3u8:playlist("#PLURX-PICTURE-LEAD-MS:185\n")}};
  for(const reload of [1,2]) for(const fn of handlers.level) fn(reload,loaded);
  // hls.js calls the earlier sound zero: local 0.185 s is the 4.500 s picture.
  assert.equal(state.mediaOriginMs,4315);
  assert.equal(state.offeredOriginMs,4500);
});

test("only the attach that opens a stream moves the player's offset",()=>{
  // Adoption wires the observers onto a stream whose lead is already in the
  // origin it committed, while the playlist still reloads.
  const player=source("player.js"),prepared=source("prepared-replacement.js");
  const body=(text,name)=>text.slice(text.indexOf(`function ${name}(`)).split("\n}\n")[0];
  assert.doesNotMatch(body(player,"wireHlsObservers"),/PictureLead/);
  assert.doesNotMatch(body(prepared,"adoptPreparedHls"),/PictureLead/);
  assert.equal((player+prepared).match(/onHlsPictureLead\(hls,/g).length,3);

  const handlers=[],ctx=vm.createContext({Hls:{Events:{LEVEL_LOADED:"level"}}});
  vm.runInContext(prepared,ctx);
  let current=false; const applied=[];
  ctx.onHlsPictureLead({on:(_,fn)=>handlers.push(fn)},()=>current,ms=>applied.push(ms));
  const loaded={details:{m3u8:playlist("#PLURX-PICTURE-LEAD-MS:93\n")}};
  handlers[0](0,loaded); current=true; handlers[0](1,loaded); handlers[0](2,loaded);
  assert.deepEqual(applied,[93]);
});
