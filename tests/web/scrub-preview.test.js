'use strict';
// The seek bar's picture: which tile a position shows, what is fetched for it,
// and that nothing about it can hold up or change a seek.
const {test}=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),vm=require('node:vm');
const source=fs.readFileSync('crates/plurxd/src/web/player/scrub-preview.js','utf8');
const MANIFEST={generation:'00112233aabbccdd',interval_ms:10000,tile_width:320,tile_height:180,
  columns:5,rows:5,tile_count:720,ready_tiles:720};
const settle=async()=>{for(let i=0;i<12;i++) await new Promise(resolve=>setImmediate(resolve));};
function harness(manifest=MANIFEST){
  const element=(more={})=>({hidden:true,style:{},textContent:'',offsetWidth:240,clientWidth:1000,...more});
  const nodes={pseektip:element(),pseektipart:element(),pseektiptime:element(),pseek:element(),player:element({clientWidth:1200})};
  const p={fileId:7,key:'seven',started:true},requests=[],revoked=[],clock={ms:0};let urls=0;
  const h={nodes,p,requests,revoked,clock,hold:null,sheetStatus:200};
  const c=vm.createContext({AbortController,Math,Number,Object,Map,Error,TOKEN:'t',PLAYER:p,
    performance:{now:()=>clock.ms},document:{getElementById:id=>nodes[id]},
    URL:{createObjectURL:()=>`blob:${++urls}`,revokeObjectURL:url=>revoked.push(url)},
    Image:class{async decode(){}},
    playbackFileContextForPlayer:player=>player,playbackFileKey:context=>context.key,
    playbackFileUrl:(context,suffix)=>`/files/${context.fileId}/${suffix}`,
    clockFromSec:s=>`at ${s}`,pbTick:()=>h.draw(),
    fetch:async url=>{requests.push(url);if(h.hold) await h.hold;
      if(url.endsWith('scrub-previews')) return {status:200,json:async()=>manifest};
      return {status:h.sheetStatus,headers:{get:()=>'image/jpeg'},blob:async()=>({size:9})};}});
  vm.runInContext(source+'\nthis.api={scrubTile,scrubManifest,scrubPreviewOpen,scrubPreviewRender,scrubPreviewHover,scrubRelease,api_replace:()=>{SCRUB.manifest={...SCRUB.manifest,generation:"ffeeddccbbaa0011"};}};',c);
  h.at=null;h.total=7200;
  h.draw=()=>c.api.scrubPreviewRender(c.PLAYER,h.at,h.total);
  h.show=s=>{h.at=s;h.draw();};
  return Object.assign(h,c.api,{c});
}
test('a position maps to one cell of one sheet, and an unmade tile to none',()=>{
  const {scrubTile}=harness(),plain=value=>JSON.parse(JSON.stringify(value));
  assert.deepEqual(plain(scrubTile(MANIFEST,0)),{sheet:0,column:0,row:0});
  assert.deepEqual(plain(scrubTile(MANIFEST,69999)),{sheet:0,column:1,row:1});
  assert.deepEqual(plain(scrubTile(MANIFEST,250000)),{sheet:1,column:0,row:0});
  assert.deepEqual(plain(scrubTile(MANIFEST,7200000)),{sheet:28,column:4,row:3},'the end is the last tile');
  assert.equal(scrubTile({...MANIFEST,ready_tiles:25},250000),null);
  assert.equal(scrubTile(null,0),null);
});
test('a manifest that says nothing is ready, or nonsense, is not drawn from',()=>{
  const {scrubManifest}=harness();
  assert.ok(scrubManifest({...MANIFEST}));
  for(const bad of [{ready_tiles:0},{ready_tiles:721},{interval_ms:0},{columns:0},{generation:'../x'},{tile_width:1.5}])
    assert.equal(scrubManifest({...MANIFEST,...bad}),null,JSON.stringify(bad));
  assert.equal(scrubManifest(null),null);
});
test('the time shows at once and its picture follows',async()=>{
  const h=harness();h.show(600);
  assert.equal(h.nodes.pseektip.hidden,false);
  assert.equal(h.nodes.pseektiptime.textContent,'at 600');
  assert.equal(h.nodes.pseektipart.hidden,true,'nothing is drawn before it is there');
  await settle();
  assert.deepEqual(h.requests,['/files/7/scrub-previews','/files/7/scrub-previews/00112233aabbccdd/2']);
  const art=h.nodes.pseektipart;
  assert.equal(art.hidden,false);
  assert.equal(art.style.width,'240px');assert.equal(art.style.height,'135px');
  assert.equal(art.style.backgroundPosition,'-0px -270px');
  h.show(null);assert.equal(h.nodes.pseektip.hidden,true);
});
test('nothing is asked before the first picture',async()=>{
  const h=harness();h.p.started=false;h.show(600);await settle();
  assert.equal(h.nodes.pseektip.hidden,false,'the time is there all the same');
  assert.deepEqual(h.requests,[]);
  h.p.started=true;h.show(600);await settle();
  assert.equal(h.requests.length,2);
});
test('a sheet that arrives after the file was replaced is not drawn',async()=>{
  const first={...MANIFEST,ready_tiles:100},h=harness(first);
  await h.scrubPreviewOpen(h.p);
  let go;h.hold=new Promise(resolve=>{go=resolve;});
  h.show(0);await settle();
  // The refresh answers with a new generation while the old sheet is on its way.
  Object.assign(first,{generation:'ffeeddccbbaa0011'});
  h.api_replace();
  go();h.hold=null;await settle();
  assert.equal(h.revoked.length>=1,true,'the old sheet is let go');
  assert.deepEqual(h.requests.slice(-1),['/files/7/scrub-previews/ffeeddccbbaa0011/0']);
});
test('a sweep along the bar loads one sheet at a time and then only the last place',async()=>{
  const h=harness();await h.scrubPreviewOpen(h.p);h.requests.length=0;
  let release;h.hold=new Promise(resolve=>{release=resolve;});
  for(let s=0;s<=7000;s+=50) h.show(s);
  assert.equal(h.requests.length,1,'one load in flight however far the pointer goes');
  release();h.hold=null;await settle();
  assert.deepEqual(h.requests.map(url=>url.split('/').pop()),['0','28']);
});
test('a server without tiles leaves the time alone and is not asked again at once',async()=>{
  const h=harness({...MANIFEST,ready_tiles:0,tile_width:0,tile_height:0});
  for(const s of [1,2,3]){h.show(s);await settle();}
  assert.deepEqual(h.requests,['/files/7/scrub-previews']);
  assert.equal(h.nodes.pseektip.hidden,false);assert.equal(h.nodes.pseektipart.hidden,true);
  h.clock.ms=14999;h.show(4);await settle();
  assert.equal(h.requests.length,1);
  h.clock.ms=15000;h.show(4);await settle();
  assert.equal(h.requests.length,2,'an unfinished set may have grown');
});
test('a sheet that fails is left alone for a while',async()=>{
  const h=harness();h.sheetStatus=404;h.show(5);await settle();h.show(6);await settle();
  assert.equal(h.requests.length,2);assert.equal(h.nodes.pseektipart.hidden,true);
  h.sheetStatus=200;h.clock.ms=10000;h.show(7);await settle();
  assert.equal(h.nodes.pseektipart.hidden,false);
});
test('the tip stays over the bar at both ends',async()=>{
  const h=harness();
  h.show(0);assert.equal(h.nodes.pseektip.style.left,'120px');
  h.show(3600);assert.equal(h.nodes.pseektip.style.left,'500px');
  h.show(7200);assert.equal(h.nodes.pseektip.style.left,'880px');
});
test('hover shows a place, a chosen place wins over it, and leaving hides it',()=>{
  const h=harness();h.scrubPreviewHover(h.p,40);
  assert.equal(h.nodes.pseektiptime.textContent,'at 40');
  h.show(90);assert.equal(h.nodes.pseektiptime.textContent,'at 90');
  h.at=null;h.scrubPreviewHover(h.p,null);assert.equal(h.nodes.pseektip.hidden,true);
});
test('the next video starts with nothing of the last one',async()=>{
  const h=harness();h.show(5);await settle();
  const next={fileId:8,started:true,key:'eight'};h.c.PLAYER=next;h.show(5);
  assert.equal(h.revoked.length,1);assert.equal(h.nodes.pseektipart.hidden,true);
  await settle();assert.equal(h.requests[2],'/files/8/scrub-previews');
  h.scrubRelease();assert.equal(h.revoked.length,2);
});
test('a channel and a book show no preview, because their bar is not one file',()=>{
  const h=harness();
  for(const more of [{libraryChannel:{}},{bookDuration:5000}]){
    h.c.PLAYER={...h.p,...more};h.show(5);
    assert.equal(h.nodes.pseektip.hidden,true);
  }
  assert.equal(h.requests.length,0);
});
