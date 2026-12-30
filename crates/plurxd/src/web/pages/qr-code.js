"use strict";
// Every QR code this page draws itself, with the Cinema icon on its center. The two the server draws as SVG use
// crates/plurx-core/src/branded_qr.rs. A code needs at least medium correction to spare the modules under the icon.

// The width of the square the icon covers, in modules: a fifth of the code, and odd to sit on its center.
function cinemaQRIconModules(size){return Math.floor(size/10)*2+1;}
// docs/brand/icon-master.svg, drawn on its own rounded field with a white edge.
function cinemaQRIcon(ctx,left,width){
  const unit=width*.88/1024,edge=left+width*.06,at=v=>edge+v*unit;
  ctx.fillStyle="#fff";ctx.fillRect(left,left,width,width);
  ctx.fillStyle="#0a0a0c";ctx.beginPath();ctx.moveTo(at(512),at(0));
  for(const [x1,y1,x2,y2] of [[1024,0,1024,512],[1024,1024,512,1024],[0,1024,0,512],[0,0,512,0]])ctx.arcTo(at(x1),at(y1),at(x2),at(y2),205*unit);
  ctx.closePath();ctx.fill();
  ctx.lineCap="round";ctx.strokeStyle="#ededef";ctx.lineWidth=110*unit;ctx.beginPath();ctx.arc(at(512),at(512),250*unit,Math.PI/4,-Math.PI/4);ctx.stroke();
  ctx.strokeStyle="#e5484d";ctx.lineWidth=48*unit;ctx.beginPath();ctx.moveTo(at(445),at(650));ctx.lineTo(at(545),at(650));ctx.stroke();
}
// The white quiet zone of four modules is part of the code, in every theme. False when canvas drawing is unavailable.
function cinemaQRDraw(canvas,size,dark,scale,icon=cinemaQRIconModules(size)){
  canvas.width=canvas.height=(size+8)*scale;
  const ctx=canvas.getContext("2d");if(!ctx)return false;
  ctx.fillStyle="#fff";ctx.fillRect(0,0,canvas.width,canvas.height);ctx.fillStyle="#000";
  for(let y=0;y<size;y++)for(let x=0;x<size;x++)if(dark(x,y))ctx.fillRect((x+4)*scale,(y+4)*scale,scale,scale);
  cinemaQRIcon(ctx,((size-icon)/2+4)*scale,icon*scale);
  return true;
}
