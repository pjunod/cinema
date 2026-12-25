"use strict";
// Sign a new device in from a signed-in one (docs/features/DEVICE-SIGN-IN.md).
// Both halves live here: the panel on the sign-in screen (new device) and the
// #/link-device page (approver). The request's secret stays in memory only.

// Codes use 8 of these; `-` and spaces are only how people type them.
function linkDeviceCode(value){ return String(value??"").toUpperCase().replace(/[\s-]/g,""); }
function linkDeviceCodeValid(code){ return /^[23456789ABCDEFGHJKLMNPQRSTUVWXYZ]{8}$/.test(code); }
function linkDeviceCodeText(code){ const c=linkDeviceCode(code); return c.slice(0,4)+"-"+c.slice(4); }
function linkDeviceUrl(origin,code,instance){
  return `${origin}/#/link-device?code=${encodeURIComponent(linkDeviceCode(code))}${instance?"&server="+encodeURIComponent(instance):""}`;
}
function linkDeviceRoute(hash){ return hash==="#/link-device"||String(hash).startsWith("#/link-device?"); }
function linkDeviceParse(hash){
  const q=new URLSearchParams(String(hash).split("?").slice(1).join("?"));
  return {code:linkDeviceCode(q.get("code")),server:q.get("server")||""};
}
// What one poll means. A request the server no longer knows (404), or one that
// outlived itself while polls were failing, is replaced; any other failure is
// waited out.
function deviceSignInNext(reply,error,outlived){
  if(error) return error.status===404||outlived?"restart":"wait";
  if(reply?.status==="approved") return reply.token&&reply.user?"approved":"restart";
  if(reply?.status==="denied"||reply?.status==="scanned") return reply.status;
  if(reply?.status==="expired"||outlived) return "restart";
  return "pending";
}

// ---- new device -----------------------------------------------------------
// One request at a time, kept across repaints of the sign-in screen: boot can
// paint it twice, and every start counts against the server's per-address cap.
let DEVICE_SIGN_IN=null;
function deviceSignInStop(){
  const job=DEVICE_SIGN_IN;DEVICE_SIGN_IN=null;
  if(job) clearTimeout(job.timer);
}
// Beside the password form, never inside it.
function deviceSignInShow(){
  const center=document.querySelector("#app .center"); if(!center) return;
  center.classList.add("with-device");
  const panel=document.createElement("section");
  panel.id="device-signin";panel.className="card auth devicesignin";
  panel.innerHTML=`<h2>Sign in with another device</h2><div id="device-signin-body"></div>`;
  center.appendChild(panel);
  if(DEVICE_SIGN_IN) deviceSignInPaint(DEVICE_SIGN_IN); else void deviceSignInStart();
}
function deviceSignInHide(){
  deviceSignInStop();
  document.getElementById("device-signin")?.remove();
  document.querySelector("#app .center")?.classList.remove("with-device");
}
function deviceSignInPaint(job){
  const body=document.getElementById("device-signin-body"); if(!body) return;
  if(job.status==="starting"){ body.innerHTML='<p class="muted" role="status">Getting a code…</p>'; return; }
  if(job.status==="denied"){
    body.innerHTML='<p role="status">Sign-in was declined on the other device.</p><button type="button" onclick="deviceSignInStart()">New code</button>';
    return;
  }
  const url=linkDeviceUrl(location.origin,job.code,SERVER?.instance_id);
  body.innerHTML=`<p class="muted">Scan with your phone, or in ${APP_NAME} on a signed-in device choose <b>Sign in another device</b> and type the code.</p>
    <canvas id="device-signin-qr" role="img" aria-label="QR code to sign in this device"></canvas>
    <p class="devicecode">${esc(linkDeviceCodeText(job.code))}</p>
    <p role="status">${job.status==="scanned"?"Confirm on your other device":"Waiting for your other device…"}</p>`;
  deviceSignInDraw(/** @type {HTMLCanvasElement} */(document.getElementById("device-signin-qr")),url);
}
// The white quiet zone is part of the code, in every theme.
function deviceSignInDraw(canvas,text){
  const qr=qrcodegen.QrCode.encodeBinary(Array.from(new TextEncoder().encode(text)),qrcodegen.QrCode.Ecc.MEDIUM);
  const scale=Math.max(2,Math.floor(440/(qr.size+8))),ctx=canvas.getContext("2d"); if(!ctx) return;
  canvas.width=canvas.height=(qr.size+8)*scale;
  ctx.fillStyle="#fff";ctx.fillRect(0,0,canvas.width,canvas.height);ctx.fillStyle="#000";
  for(let y=0;y<qr.size;y++)for(let x=0;x<qr.size;x++)if(qr.getModule(x,y))ctx.fillRect((x+4)*scale,(y+4)*scale,scale,scale);
}
async function deviceSignInStart(){
  deviceSignInStop();
  const job={status:"starting",id:"",secret:"",code:"",interval:2,deadline:0,busy:false,timer:null};
  DEVICE_SIGN_IN=job;deviceSignInPaint(job);
  try{
    const r=await api("/auth/device-sign-ins",{method:"POST",body:{device:"Web"}});
    if(DEVICE_SIGN_IN!==job) return;
    Object.assign(job,{status:"pending",id:r.id,secret:r.secret,code:r.code,
      interval:Math.max(1,Number(r.interval)||2),deadline:Date.now()+(Number(r.expires_in)||300)*1000});
    deviceSignInPaint(job);
    deviceSignInSchedule(job);
  }catch(e){
    // An older node (404), a busy server (429) or no answer: the password form
    // is the whole sign-in screen, as it always was.
    if(DEVICE_SIGN_IN===job) deviceSignInHide();
  }
}
// A hidden tab does not poll; visibilitychange picks the request up again.
function deviceSignInSchedule(job){
  clearTimeout(job.timer);
  if(DEVICE_SIGN_IN!==job||document.hidden) return;
  job.timer=setTimeout(()=>deviceSignInPoll(job),job.interval*1000);
}
async function deviceSignInPoll(job){
  if(DEVICE_SIGN_IN!==job||job.busy||document.hidden) return;
  // The panel is gone, so the screen was left.
  if(!document.getElementById("device-signin")){ deviceSignInStop(); return; }
  let reply=null,error=null;
  job.busy=true;
  try{ reply=await api(`/auth/device-sign-ins/${encodeURIComponent(job.id)}/poll`,{method:"POST",body:{secret:job.secret}}); }
  catch(e){ error=e; }
  job.busy=false;
  if(DEVICE_SIGN_IN!==job) return;
  const next=deviceSignInNext(reply,error,Date.now()>=job.deadline);
  if(next==="approved"){ deviceSignInStop(); await completeSignIn(reply); return; }
  if(next==="restart"){
    // One interval of quiet first, so a server that keeps saying so is not hammered.
    job.timer=setTimeout(()=>{ if(DEVICE_SIGN_IN!==job) return;
      if(document.getElementById("device-signin")) void deviceSignInStart(); else deviceSignInStop(); },job.interval*1000);
    return;
  }
  if(next!=="wait"&&next!==job.status){ job.status=next; deviceSignInPaint(job); }
  if(next!=="denied") deviceSignInSchedule(job);
}
document.addEventListener("visibilitychange",()=>{
  const job=DEVICE_SIGN_IN; if(!job) return;
  clearTimeout(job.timer);
  if(!document.hidden&&(job.status==="pending"||job.status==="scanned")) void deviceSignInPoll(job);
});

// ---- approver -------------------------------------------------------------
function linkDeviceProblem(error){
  if(error.code==="sign_in_code_unknown") return "That code isn't waiting for anyone. Check it, or get a new code on the other device.";
  if(error.code==="sign_in_code_backoff") return "Too many wrong codes. Wait a few minutes, then try again.";
  if(error.code==="sign_in_request_gone"||error.status===410) return "This request has expired or was already decided. Get a new code on the other device.";
  if(error.status===429) return "Too many wrong codes. Wait a few minutes, then try again.";
  if(error.status===404) return "That code isn't waiting for anyone. Check it, or get a new code on the other device.";
  return error.message;
}
async function viewLinkDevice(generation){
  layoutChrome("home",`<div class="adminwrap"><section class="card linkdevice"><h1>Sign in another device</h1><div id="link-device"></div></section></div>`);
  const link=linkDeviceParse(location.hash);
  if(link.server&&link.server!==SERVER?.instance_id){
    document.getElementById("link-device").innerHTML='<p role="alert">This code is for a different server. Open it in the app that is signed in to that server.</p>';
    return;
  }
  linkDeviceForm(generation,link.code,"");
}
function linkDeviceForm(generation,code,problem){
  const box=document.getElementById("link-device"); if(!box) return;
  box.innerHTML=`<form id="link-device-form"><label for="link-code">Code shown on the other device</label>
    <input id="link-code" autocomplete="off" autocapitalize="characters" spellcheck="false" placeholder="XXXX-XXXX" maxlength="16" value="${esc(code?linkDeviceCodeText(code):"")}">
    <button>Continue</button></form><p class="err" id="link-error" role="alert">${esc(problem)}</p>`;
  const form=document.getElementById("link-device-form"),input=/** @type {HTMLInputElement} */(document.getElementById("link-code"));
  form.onsubmit=async event=>{
    event.preventDefault();
    const typed=linkDeviceCode(input.value),button=form.querySelector("button"),error=document.getElementById("link-error");
    if(!linkDeviceCodeValid(typed)){ error.textContent="Enter the 8-character code."; return; }
    button.disabled=true;error.textContent="";
    try{
      const request=await api("/auth/device-sign-ins/claim",{method:"POST",body:{code:typed}});
      if(generation===PAGE_RENDER_GENERATION) linkDeviceConfirm(generation,request);
    }catch(e){
      if(generation===PAGE_RENDER_GENERATION){ error.textContent=linkDeviceProblem(e); button.disabled=false; }
    }
  };
}
function linkDeviceConfirmHtml(request){
  const device=request.device||"this device";
  return `<h2>Sign in ${esc(device)}?</h2><p>It will be signed in as <b>${esc(ME.username)}</b>.</p><p class="muted">Address: ${esc(request.address)}</p>
    ${request.same_network===false?'<p class="linkwarn" role="alert"><b>This device is on a different network.</b> Approve only a device that is in front of you. If someone sent you this code or link, do not approve it.</p>':""}
    <div class="linkactions"><button type="button" data-link="approve">Approve</button><button type="button" class="ghost" data-link="deny">Don't approve</button></div><p class="err" id="link-error" role="alert"></p>`;
}
function linkDeviceConfirm(generation,request){
  const box=document.getElementById("link-device"); if(!box) return;
  box.innerHTML=linkDeviceConfirmHtml(request);
  const buttons=/** @type {NodeListOf<HTMLButtonElement>} */(box.querySelectorAll("[data-link]"));
  buttons.forEach(button=>{ button.onclick=async()=>{
    const approve=button.dataset.link==="approve";
    buttons.forEach(other=>{ other.disabled=true; });
    try{
      await api(`/auth/device-sign-ins/${encodeURIComponent(request.id)}/${approve?"approve":"deny"}`,{method:"POST"});
      if(generation!==PAGE_RENDER_GENERATION) return;
      box.innerHTML=`<p role="status">${approve?`Approved. ${esc(request.device||"The other device")} will finish signing in shortly.`:"Not approved. The other device was not signed in."}</p><button type="button" class="ghost" onclick="location.hash='#/'">Done</button>`;
    }catch(e){
      if(generation!==PAGE_RENDER_GENERATION) return;
      if(e.status===404||e.status===410){ linkDeviceForm(generation,"",linkDeviceProblem({status:410})); return; }
      document.getElementById("link-error").textContent=e.message;
      buttons.forEach(other=>{ other.disabled=false; });
    }
  }; });
}
