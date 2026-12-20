"use strict";
// The inline PGS overlay is a canvas beside the video inside #player. It must
// stay drawn under the player's own fullscreen (#player), and a direct-play
// stall restart that replaces the media attachment in place must attach it
// again: resetMediaSource tears it down with the old attachment.
const test=require("node:test"),assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path"),vm=require("node:vm");
const acorn=require("../vendor/acorn.js");
const WEB=path.join(__dirname,"../../crates/plurxd/src/web");
function declaration(file,name){
  const source=fs.readFileSync(path.join(WEB,file),"utf8");
  const node=acorn.parse(source,{ecmaVersion:"latest"}).body
    .find(item=>item.type==="FunctionDeclaration"&&item.id.name===name);
  assert.ok(node,`the shipped ${name} exists in ${file}`);
  return source.slice(node.start,node.end);
}

function supportContext(fullscreenElement){
  class HTMLVideoElement{}
  HTMLVideoElement.prototype.requestVideoFrameCallback=()=>0;
  const ctx=vm.createContext({HTMLVideoElement,createImageBitmap:()=>null,ResizeObserver:class{},
    document:{fullscreenElement,pictureInPictureElement:null}});
  vm.runInContext(declaration("player/decode-tiers.js","pgsOverlaySupported"),ctx);
  return ctx;
}
function node(id,children=[]){
  return {id,contains(other){return other===this||children.some(child=>child.contains(other));}};
}

test("the player's own fullscreen keeps the inline PGS overlay",()=>{
  const video=node("video"),player=node("player",[video]);
  video.parentElement=player;
  assert.equal(supportContext(null).pgsOverlaySupported(video),true,"inline");
  assert.equal(supportContext(player).pgsOverlaySupported(video),true,
    "element fullscreen on #player holds the canvas");
  const modal=node("modal",[player]);
  assert.equal(supportContext(modal).pgsOverlaySupported(video),true,
    "an ancestor of #player in fullscreen holds it too");
});

test("fullscreen that leaves the canvas behind refuses the overlay",()=>{
  const video=node("video"),player=node("player",[video]);
  video.parentElement=player;
  assert.equal(supportContext(video).pgsOverlaySupported(video),false,"the video element alone");
  assert.equal(supportContext(node("elsewhere")).pgsOverlaySupported(video),false,"another element");
  assert.equal(supportContext(player).pgsOverlaySupported(),false,
    "with no video to place, any fullscreen is refused");
});

function reattachContext(player){
  const attached=[];
  const ctx=vm.createContext({attachPlaybackSubtitle:(v,me,index)=>{attached.push({v,me,index});return Promise.resolve();}});
  vm.runInContext(declaration("player/audio-sync.js","reattachPgsOverlay"),ctx);
  return {attached,run:video=>ctx.reattachPgsOverlay(video,player)};
}

test("a torn-down PGS overlay attaches again to the replacement media",()=>{
  const player={curSub:3,burnedSub:null,_pgsOverlayCleanup:null,subs:[{index:3,overlay:"pgs-v1"}]};
  const video={};
  const {attached,run}=reattachContext(player);
  assert.equal(run(video),true);
  assert.deepEqual(attached,[{v:video,me:player,index:3}]);
});

test("re-attach leaves text, burned, absent and still-live overlays alone",()=>{
  const cases=[
    {curSub:3,burnedSub:null,_pgsOverlayCleanup:null,subs:[{index:3}]},
    {curSub:3,burnedSub:3,_pgsOverlayCleanup:null,subs:[{index:3,overlay:"pgs-v1"}]},
    {curSub:-1,burnedSub:null,_pgsOverlayCleanup:null,subs:[{index:3,overlay:"pgs-v1"}]},
    {curSub:3,burnedSub:null,_pgsOverlayCleanup:()=>{},subs:[{index:3,overlay:"pgs-v1"}]},
  ];
  for(const player of cases){
    const {attached,run}=reattachContext(player);
    assert.equal(run({}),false);
    assert.equal(attached.length,0);
  }
});

test("the direct-play stall restart re-attaches the overlay after positioning",()=>{
  const seek=declaration("player/transport.js","seekTo");
  const branch=seek.slice(seek.indexOf("if(forceReopen && PLAYER.method==='direct_play'){"));
  assert.ok(branch.length<seek.length,"the in-place direct-play reopen branch exists");
  const body=branch.slice(0,branch.indexOf("\n    return;\n  }"));
  const position=body.indexOf("applyPlaybackAttachmentPosition(v,me,attachment,targetSec);");
  const reattach=body.indexOf("reattachPgsOverlay(v,me);");
  assert.ok(body.includes("resetMediaSource(v);"),"the branch replaces the attachment");
  assert.ok(position>0&&reattach>position,"the overlay re-attaches once the new attachment is positioned");
});
