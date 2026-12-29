"use strict";
// Each QR code this page draws itself is drawn into pixels here, icon included, and read back.
const test=require("node:test"),assert=require("node:assert/strict"),fs=require("node:fs"),vm=require("node:vm");
const web=file=>fs.readFileSync("crates/plurxd/src/web/"+file,"utf8");
const context=vm.createContext({TextEncoder,URL,URLSearchParams,setTimeout,clearTimeout,document:{addEventListener(){}},addEventListener(){}});
context.window=context;
for(const file of ["vendor/qrcodegen.js","vendor/jsQR.js","core/remote-guard.js","pages/remote-pairing.js","pages/device-sign-in.js","pages/qr-code.js"])vm.runInContext(web(file),context);

// Enough of a 2D canvas for squares and the icon: a filled path paints the square around it.
function canvas(){
  const page={width:0,height:0,icon:null,strokes:0};let colour="",path=[];
  const paint=(left,top,width,height)=>{
    page.pixels??=new Uint8ClampedArray(page.width*page.height*4).fill(255);
    const shade=colour==="#fff"?255:0;
    for(let y=Math.round(top);y<Math.round(top+height);y++)page.pixels.fill(shade,(y*page.width+Math.round(left))*4,(y*page.width+Math.round(left+width))*4);
    for(let i=3;i<page.pixels.length;i+=4)page.pixels[i]=255;
  };
  const box=()=>{const xs=path.map(p=>p[0]),ys=path.map(p=>p[1]);return [Math.min(...xs),Math.min(...ys),Math.max(...xs)-Math.min(...xs),Math.max(...ys)-Math.min(...ys)];};
  const ctx={set fillStyle(value){colour=value;},fillRect(...at){if(colour==="#fff"&&page.pixels)page.icon=at;paint(...at);},
    beginPath(){path=[];},moveTo(x,y){path.push([x,y]);},lineTo(){},arc(){},closePath(){},arcTo(x1,y1,x2,y2){path.push([x1,y1],[x2,y2]);},fill(){paint(...box());},stroke(){page.strokes++;}};
  page.getContext=()=>ctx;return page;
}
function check(drawn,text){
  const [left,top,width]=drawn.icon;
  assert.equal(left,top);assert.equal(left*2+width,drawn.width,"centered");assert.equal(drawn.strokes,2);
  assert.ok(width/drawn.width>.1&&width/drawn.width<.25,String(width/drawn.width));
  assert.equal(context.jsQR(drawn.pixels,drawn.width,drawn.height)?.data,text);
}
test("the device sign-in code carries the Cinema icon and still reads",()=>{
  for(const origin of ["http://nas:80","http://10.42.4.14:32400","https://cinema.a-rather-long-tailnet-name.ts.net:32443"]){
    const text=vm.runInContext("linkDeviceUrl",context)(origin,"K7QM2XRD","6f1c2f7e-52a1-4f0e-9d55-0a1b2c3d4e5f"),drawn=canvas();
    vm.runInContext("deviceSignInDraw",context)(drawn,text);check(drawn,text);
  }
});
test("the screen pairing code carries the Cinema icon and still reads",()=>{
  const id="6f1c2f7e-52a1-4f0e-9d55-0a1b2c3d4e5f",text=`cinema-remote://pair?server_instance_id=${id}&owner_node_id=${id}&session_id=${id}&receiver_epoch=${id}&challenge_id=${id}#code=12345678`;
  const {QrCode}=vm.runInContext("qrcodegen",context),qr=QrCode.encodeBinary(Array.from(new TextEncoder().encode(text)),QrCode.Ecc.MEDIUM),drawn=canvas();
  const rows=Array.from({length:qr.size},(_,y)=>Array.from({length:qr.size},(_,x)=>qr.getModule(x,y)?"1":"0").join(""));
  assert.equal(vm.runInContext("cinemaRemoteQr",context)(drawn,vm.runInContext("(json)=>JSON.parse(json)",context)(JSON.stringify(rows))),true);check(drawn,text);
});
