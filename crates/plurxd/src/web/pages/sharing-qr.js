"use strict";

// Invitations never leave this browser for QR encoding or image decoding.
// A scan fills a revision-fenced draft; the owner still explicitly imports it.
let SHARING_QR_JOB=null;
function sharingQRStop(){
  const job=SHARING_QR_JOB;SHARING_QR_JOB=null;
  if(!job)return;
  if(job.timer)clearTimeout(job.timer);
  job.stream?.getTracks().forEach(track=>track.stop());
  job.dialog?.remove();
}
function sharingQRBegin(){
  sharingQRStop();
  const s=SHARING_MANAGEMENT,e=s?.editor;
  if(!s||!e||!["import","repair"].includes(e.mode)||e.busy||e.saved||!sharingCurrent(s.capture))return null;
  const job={state:s,editor:e,revision:e.revision};SHARING_QR_JOB=job;return job;
}
function sharingQRCurrent(job){
  return SHARING_QR_JOB===job&&SHARING_MANAGEMENT===job.state&&job.state.editor===job.editor&&job.editor.revision===job.revision&&!job.editor.busy&&!job.editor.saved&&sharingCurrent(job.state.capture);
}
// The QR-only compact form carries the JSON inside a cinema-connect-v1 text without its two base64 layers:
// "cinema-connect-qr1:" + invitation JSON + newline + network JSON, printable ASCII. A scan restores the v1
// text; the v1 checks here and on the server stay the authority. The cap is what one QR code can hold.
function sharingQRInvitation(text){
  if(typeof text==="string"&&text.startsWith("CINEMA2:"))return sharingQRUnpack(text);
  if(typeof text!=="string"||!text.startsWith("cinema-connect-qr1:"))return sharingInvitation(text);
  const parts=text.length<=2953&&/^cinema-connect-qr1:(\{[ -~]*\})\n(\[\{[ -~]*\}\])$(?![\s\S])/.exec(text);
  if(!parts)throw new Error("This QR code is not a Cinema sharing invitation.");
  const encode=value=>btoa(value).replaceAll("+","-").replaceAll("/","_").replace(/=+$/,"");
  return sharingInvitation("cinema-connect-v1:"+encode(`{"version":1,"invitation":"cinema-share-v1:${encode(parts[1])}","network":${parts[2]}}`));
}
// The packed form a server puts in `invitation_qr`: base32 of the invitation's own values. The layout is in
// crates/plurx-core/src/sharing_invitation_pack.rs. A scan restores the v1 text, which the server then checks.
function sharingQRUnpack(text){
  const refuse=()=>{throw new Error("This QR code is not a Cinema sharing invitation.");};
  const regroup=(input,from,to,fill)=>{
    const out=[];let held=0,bits=0;
    for(const value of input){held=held<<from|value;bits+=from;while(bits>=to){bits-=to;out.push(held>>bits&(1<<to)-1);}held&=(1<<bits)-1;}
    if(fill&&bits)out.push(held<<to-bits&(1<<to)-1);
    return out;
  };
  const alphabet="ABCDEFGHIJKLMNOPQRSTUVWXYZ234567",body=text.slice(8);
  if(text.length>4296||!/^[A-Z2-7]+$(?![\s\S])/.test(body))refuse();
  const bytes=regroup(Array.from(body,c=>alphabet.indexOf(c)),5,8,false);
  if(regroup(bytes,8,5,true).map(v=>alphabet[v]).join("")!==body)refuse();
  let at=0;
  const take=count=>{if(at+count>bytes.length)refuse();return bytes.slice(at,at+=count);},byte=()=>take(1)[0];
  const string=()=>{const value=take(byte());try{return new TextDecoder("utf-8",{fatal:true,ignoreBOM:true}).decode(Uint8Array.from(value));}catch{return refuse();}};
  const hex=value=>value.map(v=>v.toString(16).padStart(2,"0")).join(""),uuid=()=>hex(take(16)).replace(/^(.{8})(.{4})(.{4})(.{4})/,"$1-$2-$3-$4-");
  const encode=value=>btoa(String.fromCharCode(...value)).replaceAll("+","-").replaceAll("/","_").replace(/=+$/,"");
  const wire=value=>encode(new TextEncoder().encode(JSON.stringify(value)));
  const server_id=uuid(),catalogue_epoch=uuid(),invitation_id=uuid(),secret=encode(take(32)),expires_at_ms=take(6).reduce((sum,v)=>sum*256+v,0),name=string(),end=string(),count=byte();
  if(count<1||count>4||/[\u0000-\u001f\u007f-\u009f]/.test(name))refuse();
  const endpoints=[],network=[];
  for(let i=0;i<count;i++){
    const flags=byte();if(flags>7)refuse();
    const ipv4=take(4).join(".");
    let ipv6=null;
    if(flags&1){const v=[0xfd,0x7a,0x11,0x5c,0xa1,0xe0,...take(10)];ipv6=Array.from({length:8},(_,k)=>(v[2*k]<<8|v[2*k+1]).toString(16)).join(":");}
    const port=flags&2?byte()*256+byte():32443,spki_sha256=hex(take(32)),ts_fqdn=string()+end;
    if(flags&4){
      const length=byte(),code=regroup(take(Math.ceil(length*6/8)),8,6,false).slice(0,length);
      network.push({ts_fqdn,invite_url:"https://login.tailscale.com/admin/invite/"+code.map(v=>"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"[v]).join("")});
    }
    endpoints.push({ipv4,ipv6,ts_fqdn,port,spki_sha256});
  }
  if(at!==bytes.length)refuse();
  const invitation="cinema-share-v1:"+wire({version:1,server_id,catalogue_epoch,name,endpoints,invitation_id,secret,expires_at_ms});
  return sharingInvitation(network.length?"cinema-connect-v1:"+wire({version:1,invitation,network}):invitation);
}
function sharingQRFinish(job,text,error=""){
  if(!sharingQRCurrent(job))return;
  const e=job.editor;
  if(text!==null){
    try{sharingEdit("text",sharingQRInvitation(text));e.qrNotice="Invitation read. Choose Import invitation, then follow the connection and pairing steps.";e.error="";}
    catch{e.error="This QR code is not a Cinema sharing invitation.";}
  }else if(error)e.error=error;
  sharingQRStop();sharingPaint();
}
function sharingQRMatrix(text){
  // The packed form is upper case, so it takes QR's compact character mode. Medium correction also covers the icon.
  if(typeof text==="string"&&text.startsWith("CINEMA2:")){sharingQRUnpack(text);return qrcodegen.QrCode.encodeText(text,qrcodegen.QrCode.Ecc.MEDIUM);}
  sharingInvitation(text);
  const bytes=new TextEncoder().encode(text);
  // Version 40 holds 2331 bytes at M correction and 2953 at L. An invitation
  // for four serving nodes needs the extra room; smaller ones keep M.
  if(bytes.length>2953)throw new Error("This invitation is too large for one QR code. Copy the invitation text and send it to the other owner instead.");
  const {LOW,MEDIUM}=qrcodegen.QrCode.Ecc;
  return qrcodegen.QrCode.encodeBinary(Array.from(bytes),bytes.length>2331?LOW:MEDIUM);
}
// The width of the square the Cinema icon covers, in modules: a fifth of the code, and odd to sit on its center.
function sharingQRIconModules(size){return Math.floor(size/10)*2+1;}
// docs/brand/icon-master.svg, drawn on its own rounded field with a white edge.
function sharingQRIcon(ctx,left,width){
  const unit=width*.88/1024,edge=left+width*.06,at=v=>edge+v*unit;
  ctx.fillStyle="#fff";ctx.fillRect(left,left,width,width);
  ctx.fillStyle="#0a0a0c";ctx.beginPath();ctx.moveTo(at(512),at(0));
  for(const [x1,y1,x2,y2] of [[1024,0,1024,512],[1024,1024,512,1024],[0,1024,0,512],[0,0,512,0]])ctx.arcTo(at(x1),at(y1),at(x2),at(y2),205*unit);
  ctx.closePath();ctx.fill();
  ctx.lineCap="round";ctx.strokeStyle="#ededef";ctx.lineWidth=110*unit;ctx.beginPath();ctx.arc(at(512),at(512),250*unit,Math.PI/4,-Math.PI/4);ctx.stroke();
  ctx.strokeStyle="#e5484d";ctx.lineWidth=48*unit;ctx.beginPath();ctx.moveTo(at(445),at(650));ctx.lineTo(at(545),at(650));ctx.stroke();
}
function sharingQRCanvas(text){
  const packed=text.startsWith("CINEMA2:"),qr=sharingQRMatrix(text),shown=packed&&qr.size>80?3:4,canvas=document.createElement("canvas");
  const scale=packed?12:Math.max(4,Math.floor(1024/(qr.size+8)));
  canvas.width=canvas.height=(qr.size+8)*scale;
  canvas.style.width=(qr.size+8)*shown+"px";
  const ctx=canvas.getContext("2d");if(!ctx)throw new Error("QR images are unavailable in this browser. Expand Invitation text to copy it.");
  ctx.fillStyle="#fff";ctx.fillRect(0,0,canvas.width,canvas.height);ctx.fillStyle="#000";
  for(let y=0;y<qr.size;y++)for(let x=0;x<qr.size;x++)if(qr.getModule(x,y))ctx.fillRect((x+4)*scale,(y+4)*scale,scale,scale);
  if(packed){const icon=sharingQRIconModules(qr.size);sharingQRIcon(ctx,((qr.size-icon)/2+4)*scale,icon*scale);}
  return canvas;
}
// The small code's text, or "" when this server sent none; an unreadable one is never drawn.
function sharingQRPacked(invitation){
  const text=invitation.invitation_qr;if(typeof text!=="string"||!text.startsWith("CINEMA2:"))return "";
  try{sharingQRUnpack(text);return text;}catch{return "";}
}
// Every copy of the secret this page holds for a created invitation.
function sharingQRForget(invitation){invitation.invitation="";invitation.invitation_qr="";invitation.qrImage="";}
// A Cinema from before the small code reads only the one with the whole invitation text in it.
function sharingQROlder(older){
  const s=SHARING_MANAGEMENT,invitation=s?.invitation;if(!invitation||s.busy||!sharingCurrent(s.capture))return;
  invitation.qrOlder=older;invitation.qrImage="";invitation.qrError="";invitation.qrWidth="";s.invitationCopyNotice="";sharingPaint();
}
function sharingQRImage(invitation){
  if(!invitation.qrImage&&!invitation.qrError){
    try{
      const packed=invitation.qrOlder?"":sharingQRPacked(invitation),canvas=sharingQRCanvas(packed||invitation.invitation);
      // Whole CSS pixels a module: any other width gives a 1x monitor uneven modules.
      if(packed||invitation.invitation.length>1300)invitation.qrWidth=canvas.style.width;
      invitation.qrImage=canvas.toDataURL("image/png");
    }
    catch(error){invitation.qrError=error.message;}
  }
  return invitation.qrImage;
}
function sharingQRResultHTML(s){
  const invitation=s.invitation,image=sharingQRImage(invitation),packed=sharingQRPacked(invitation);
  const older=packed?`<p class="hint">${invitation.qrOlder?`This larger code is for a Cinema that could not read the small one. ${sharingButton("Show the small code","sharingQROlder(false)",s.busy)}`:`If the other Cinema can’t read this code, it runs an older version. ${sharingButton("Show the larger code","sharingQROlder(true)",s.busy)}`}</p>`:"";
  return `<section id="sharing-invitation-result" class="sharing-invitation" tabindex="-1"><h4>Invitation created</h4><p role="status">Your invitation is ready.</p>${image?`<p>Send this QR code to the other owner. On their Cinema they open Settings → Sharing → Accept invitation and scan or upload it.</p><img class="sharing-qr-image${packed&&!invitation.qrOlder?" packed":""}"${invitation.qrWidth?` style="width:min(100%,${invitation.qrWidth})"`:""} src="${image}" alt="Cinema sharing invitation QR code"><p>${sharingButton("Save QR code","sharingQRExport(false)",s.busy)} ${typeof navigator!=="undefined"&&navigator.share?sharingButton("Share QR code","sharingQRExport(true)",s.busy):""}</p>`:`<p role="status">${esc(invitation.qrError)}</p>`}${older}<p>${image?"This QR code":"This text"} contains a secret invitation. Share it only with the intended Cinema owner. The secret is cleared here when you leave Sharing; saved copies remain on your device.</p><details id="sharing-invitation-details"${!image||s.invitationTextOpen?" open":""}><summary>Invitation text</summary><textarea id="sharing-invitation-text" aria-label="Invitation to copy" readonly autocomplete="off" spellcheck="false" onfocus="this.select()">${esc(invitation.invitation)}</textarea>${sharingButton("Copy invitation","sharingCopyInvitation()",s.busy)}</details><p role="status" aria-live="polite">${esc(s.invitationCopyNotice||"")}</p><div class="sx-panelfoot">${sharingButton("Done","sharingClearInvitation()",s.busy)}${sharingButton("Revoke invitation","sharingCancelInvitation()",s.busy,"danger sm")}</div></section>`;
}
async function sharingQRExport(share){
  const s=SHARING_MANAGEMENT,invitation=s?.invitation;if(!invitation||s.busy||!sharingCurrent(s.capture))return;
  try{
    const image=sharingQRImage(invitation);if(!image)throw new Error(invitation.qrError);
    if(share){
      const bytes=Uint8Array.from(atob(image.split(",")[1]),c=>c.charCodeAt(0)),file=new File([bytes],"cinema-sharing-invitation.png",{type:"image/png"});
      if(!navigator.canShare?.({files:[file]}))throw new Error("Image sharing is unavailable here. Use Save QR code, then send the saved image.");
      await navigator.share({files:[file],title:"Cinema sharing invitation"});
    }else{
      const link=document.createElement("a");link.href=image;link.download="cinema-sharing-invitation.png";document.body.appendChild(link);link.click();link.remove();
    }
  }catch(error){
    if(error.name==="AbortError"||SHARING_MANAGEMENT!==s||s.invitation!==invitation||!sharingCurrent(s.capture))return;
    s.invitationCopyNotice=error.message;sharingPaint();
  }
}
function sharingQRImportHTML(e){
  return `<p>Upload the invitation QR image from the other Cinema, or scan it with this device’s camera.</p><label class="sharing-qr-upload">Upload QR code<input type="file" accept="image/*" onchange="sharingQRUpload(this)"${e.busy||e.saved?" disabled":""}></label>${typeof navigator!=="undefined"&&navigator.mediaDevices?.getUserMedia?sharingButton("Scan QR code","sharingQRScan()",e.busy||e.saved):"<p>Camera scanning needs HTTPS and a supported camera. You can upload an image or paste the invitation text.</p>"}<p role="status" aria-live="polite">${esc(e.qrNotice||"")}</p><details${e.text?" open":""}><summary>Paste invitation text</summary>${sharingInput("Secret invitation","text",e.text)}</details>`;
}
function sharingQRDecode(image){
  const width=image.width||image.videoWidth,height=image.height||image.videoHeight;
  if(!width||!height)return null;
  const factor=Math.min(1,2048/Math.max(width,height)),canvas=document.createElement("canvas");
  canvas.width=Math.max(1,Math.round(width*factor));canvas.height=Math.max(1,Math.round(height*factor));
  const ctx=canvas.getContext("2d",{willReadFrequently:true});if(!ctx)throw new Error("Image decoding is unavailable. Paste the invitation text instead.");
  ctx.drawImage(image,0,0,canvas.width,canvas.height);
  const pixels=ctx.getImageData(0,0,canvas.width,canvas.height);
  return window.jsQR(pixels.data,pixels.width,pixels.height,{inversionAttempts:"attemptBoth"})?.data??null;
}
async function sharingQRUpload(input){
  const file=input.files?.[0];input.value="";if(!file)return;
  const job=sharingQRBegin();if(!job)return;
  let bitmap;
  try{
    if(!file.type.startsWith("image/")||file.size>10*1024*1024)throw new Error("Choose a QR image no larger than 10 MiB.");
    bitmap=await createImageBitmap(file);
    if(!sharingQRCurrent(job))return;
    if(bitmap.width*bitmap.height>20000000)throw new Error("Choose a QR image under 20 megapixels, or crop it to the QR code.");
    const text=sharingQRDecode(bitmap);
    sharingQRFinish(job,text,text===null?"No QR code found. Try a clearer image or paste the invitation text.":"");
  }catch(error){sharingQRFinish(job,null,error.message||"Could not read this image. Paste the invitation text instead.");}
  finally{bitmap?.close();if(SHARING_QR_JOB===job)sharingQRStop();}
}
async function sharingQRScan(){
  const job=sharingQRBegin();if(!job)return;
  try{
    const stream=await navigator.mediaDevices.getUserMedia({audio:false,video:{facingMode:{ideal:"environment"},width:{ideal:1280},height:{ideal:1280}}});
    if(!sharingQRCurrent(job)){stream.getTracks().forEach(track=>track.stop());return;}
    job.stream=stream;
    const dialog=document.createElement("dialog");job.dialog=dialog;dialog.className="sharing-qr-scanner";
    dialog.innerHTML='<h3>Scan invitation QR code</h3><p>Point the camera at the other Cinema’s invitation.</p><video autoplay playsinline muted aria-label="Invitation QR camera preview"></video><p role="status" aria-live="polite">Looking for a QR code…</p><button type="button">Cancel scan</button>';
    dialog.querySelector("button").onclick=sharingQRStop;dialog.addEventListener("cancel",sharingQRStop);document.body.appendChild(dialog);dialog.showModal();
    const video=dialog.querySelector("video");video.srcObject=stream;await video.play();
    const scan=()=>{
      if(!sharingQRCurrent(job)){if(SHARING_QR_JOB===job)sharingQRStop();return;}
      try{
        const text=sharingQRDecode(video);
        if(text!==null){sharingQRFinish(job,text);return;}
        job.timer=setTimeout(scan,300);
      }catch(error){sharingQRFinish(job,null,error.message);}
    };
    scan();
  }catch(error){sharingQRFinish(job,null,error.name==="NotAllowedError"?"Camera access was denied. Upload a QR image or paste the invitation text.":"Camera unavailable. Upload a QR image or paste the invitation text.");}
}
