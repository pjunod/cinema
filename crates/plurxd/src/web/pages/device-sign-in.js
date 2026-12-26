"use strict";
// Sign a new device in from a signed-in one (docs/features/DEVICE-SIGN-IN.md).
// Both halves live here: the panel on the sign-in screen (new device) and the
// #/link-device page plus the nearby prompt (approver). The request's secret is
// kept for this tab only.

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
// One request at a time, kept across repaints of the sign-in screen and across
// a reload of this tab: every start counts against the server's per-address cap.
let DEVICE_SIGN_IN=null, DEVICE_SIGN_IN_UNSUPPORTED=false;
const DEVICE_SIGN_IN_KEY="plurx_device_signin";
function deviceSignInStop(){
  const job=DEVICE_SIGN_IN;DEVICE_SIGN_IN=null;
  if(job) clearTimeout(job.timer);
}
function deviceSignInJob(fields){
  return {status:"starting",id:"",secret:"",code:"",match:null,interval:2,deadline:0,busy:false,timer:null,delay:0,retryAt:0,...fields};
}
// The two-digit number the nearby prompt asks for, when the server offers one.
function deviceSignInMatch(value){ return Number.isInteger(value)&&value>=10&&value<=99?value:null; }
// sessionStorage only: the secret redeems a sign-in, so it goes with the tab.
function deviceSignInSave(job){
  try{ sessionStorage.setItem(DEVICE_SIGN_IN_KEY,JSON.stringify({id:job.id,secret:job.secret,code:job.code,match:job.match,interval:job.interval,deadline:job.deadline})); }catch(e){ void e; }
}
function deviceSignInForget(){ try{ sessionStorage.removeItem(DEVICE_SIGN_IN_KEY); }catch(e){ void e; } }
function deviceSignInSaved(now){
  try{
    const v=JSON.parse(sessionStorage.getItem(DEVICE_SIGN_IN_KEY));
    if(v&&v.id&&v.secret&&v.code&&v.deadline>now) return deviceSignInJob({status:"pending",id:v.id,secret:v.secret,code:v.code,match:deviceSignInMatch(v.match),interval:Math.max(1,Number(v.interval)||2),deadline:v.deadline});
  }catch(e){ void e; }
  deviceSignInForget();
  return null;
}
// A start that failed for now is asked again after 30 s, then every 60 s.
function deviceSignInRetryDelay(previous){ return previous?60000:30000; }
// Beside the password form, never inside it.
function deviceSignInShow(){
  if(DEVICE_SIGN_IN_UNSUPPORTED) return;
  const center=document.querySelector("#app .center"); if(!center) return;
  center.classList.add("with-device");
  const panel=document.createElement("section");
  panel.id="device-signin";panel.className="card auth devicesignin";
  panel.innerHTML=`<h2>Sign in with another device</h2><div id="device-signin-body"></div>`;
  center.appendChild(panel);
  if(DEVICE_SIGN_IN){ deviceSignInPaint(DEVICE_SIGN_IN); return; }
  const saved=deviceSignInSaved(Date.now());
  if(!saved){ void deviceSignInStart(); return; }
  DEVICE_SIGN_IN=saved;deviceSignInPaint(saved);deviceSignInSchedule(saved);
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
    ${job.match&&job.status==="pending"?`<p class="devicematch">If another device asks, choose <b>${Number(job.match)}</b></p>`:""}
    <p role="status">${job.status==="scanned"?"Confirm on your other device":"Waiting for your other device…"}</p>
    ${job.status==="scanned"?'<button type="button" onclick="deviceSignInStart()">New code</button>':""}`;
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
  deviceSignInStop();deviceSignInForget();
  const job=deviceSignInJob({});
  DEVICE_SIGN_IN=job;deviceSignInPaint(job);
  await deviceSignInRequest(job);
}
async function deviceSignInRequest(job){
  if(DEVICE_SIGN_IN!==job||job.busy) return;
  clearTimeout(job.timer);job.busy=true;
  try{
    const r=await api("/auth/device-sign-ins",{method:"POST",body:{device:"Web",nearby:true}});
    job.busy=false;
    if(DEVICE_SIGN_IN!==job) return;
    Object.assign(job,{status:"pending",id:r.id,secret:r.secret,code:r.code,match:deviceSignInMatch(r.match),delay:0,
      interval:Math.max(1,Number(r.interval)||2),deadline:Date.now()+(Number(r.expires_in)||300)*1000});
    deviceSignInSave(job);
    deviceSignInPaint(job);
    deviceSignInSchedule(job);
  }catch(e){
    job.busy=false;
    if(DEVICE_SIGN_IN!==job) return;
    // An older server has no such route: the password form is the whole
    // screen. Anything else (busy, offline, 5xx) is worth asking again.
    if(e.status===404){ DEVICE_SIGN_IN_UNSUPPORTED=true; deviceSignInHide(); return; }
    job.delay=deviceSignInRetryDelay(job.delay);job.retryAt=Date.now()+job.delay;
    deviceSignInRetry(job);
  }
}
function deviceSignInRetry(job){
  clearTimeout(job.timer);
  if(DEVICE_SIGN_IN!==job||document.hidden) return;
  job.timer=setTimeout(()=>{
    if(DEVICE_SIGN_IN!==job) return;
    if(document.getElementById("device-signin")) void deviceSignInRequest(job); else deviceSignInStop();
  },Math.max(0,job.retryAt-Date.now()));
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
  const generation=AUTH_GENERATION;
  job.busy=true;
  try{ reply=await api(`/auth/device-sign-ins/${encodeURIComponent(job.id)}/poll`,{method:"POST",body:{secret:job.secret}}); }
  catch(e){ error=e; }
  job.busy=false;
  if(DEVICE_SIGN_IN!==job) return;
  const next=deviceSignInNext(reply,error,Date.now()>=job.deadline);
  if(next==="approved"){ deviceSignInStop(); deviceSignInForget(); await completeSignIn(reply,generation); return; }
  if(next==="restart"||next==="denied") deviceSignInForget();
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
  if(document.hidden) return;
  if(job.status==="pending"||job.status==="scanned") void deviceSignInPoll(job);
  else if(job.status==="starting"&&job.delay&&!job.busy) deviceSignInRetry(job);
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
// A claimed request left undecided would hold the other device on "Confirm on
// your other device" until it expired, so leaving the question answers no.
let LINK_DEVICE_CLAIM=null;
function linkDeviceDeny(id){
  if(!TOKEN) return;   // a sign-out ends the claim by itself
  // keepalive: this has to survive the page going away.
  api(`/auth/device-sign-ins/${encodeURIComponent(id)}/deny`,{method:"POST",keepalive:true}).catch(()=>{});
}
function linkDeviceRelease(){
  const id=LINK_DEVICE_CLAIM;LINK_DEVICE_CLAIM=null;
  if(id) linkDeviceDeny(id);
}
window.addEventListener("pagehide",linkDeviceRelease);
// A request the nearby card already claimed goes straight to the question a
// scanned or typed code leads to.
let LINK_DEVICE_PICKED=null;
function linkDeviceOpen(request){
  LINK_DEVICE_PICKED=request;
  if(location.hash==="#/link-device") render(); else location.hash="#/link-device";
}
async function viewLinkDevice(generation){
  layoutChrome("home",`<div class="adminwrap"><section class="card linkdevice"><h1>Sign in another device</h1><div id="link-device"></div></section></div>`);
  const picked=LINK_DEVICE_PICKED;LINK_DEVICE_PICKED=null;
  if(picked){ linkDeviceConfirm(generation,picked); return; }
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
      if(generation===PAGE_RENDER_GENERATION) linkDeviceConfirm(generation,request); else linkDeviceDeny(request.id);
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
  LINK_DEVICE_CLAIM=request.id;
  const buttons=/** @type {NodeListOf<HTMLButtonElement>} */(box.querySelectorAll("[data-link]"));
  buttons.forEach(button=>{ button.onclick=async()=>{
    const approve=button.dataset.link==="approve";
    buttons.forEach(other=>{ other.disabled=true; });
    LINK_DEVICE_CLAIM=null;
    try{
      await api(`/auth/device-sign-ins/${encodeURIComponent(request.id)}/${approve?"approve":"deny"}`,{method:"POST"});
      if(generation!==PAGE_RENDER_GENERATION) return;
      box.innerHTML=`<p role="status">${approve?`Approved. ${esc(request.device||"The other device")} will finish signing in shortly.`:"Not approved. The other device was not signed in."}</p><button type="button" class="ghost" onclick="location.hash='#/'">Done</button>`;
    }catch(e){
      const gone=e.status===404||e.status===410;
      if(generation!==PAGE_RENDER_GENERATION){ if(!gone) linkDeviceDeny(request.id); return; }
      if(gone){ linkDeviceForm(generation,"",linkDeviceProblem({status:410})); return; }
      LINK_DEVICE_CLAIM=request.id;
      document.getElementById("link-error").textContent=e.message;
      buttons.forEach(other=>{ other.disabled=false; });
    }
  }; });
}

// ---- nearby prompt ----------------------------------------------------------
// A signed-in browser asks which devices on its network are waiting to sign in
// and offers one at a time. Picking the number shown there claims the request;
// approving it stays the #/link-device step.
const NEARBY_OFF_KEY="plurx_nearby_offer", NEARBY_MUTE_KEY="plurx_nearby_muted_until";
const NEARBY_MUTE_MS=10*60*1000, NEARBY_REFUSED=new Set();
let NEARBY=null;
function deviceSignInNearbyOffered(){ try{ return localStorage.getItem(NEARBY_OFF_KEY)!=="off"; }catch(e){ return true; } }
// A clock set back must not stretch the mute past its ten minutes.
function deviceSignInNearbyMuted(){
  try{ const now=Date.now(),until=Number(localStorage.getItem(NEARBY_MUTE_KEY)); return until>now&&until-now<=NEARBY_MUTE_MS; }
  catch(e){ return false; }
}
// Not on a television, and not in the reader a native app embeds.
function deviceSignInNearbyWanted(){
  return !!(TOKEN&&ME)&&deviceSignInNearbyOffered()
    &&!(typeof surfaceClass==="function"&&surfaceClass()==="tv")
    &&!(typeof NATIVE_READER_BOOT!=="undefined"&&NATIVE_READER_BOOT);
}
function deviceSignInNearbyStop(){
  const state=NEARBY;NEARBY=null;LINK_DEVICE_PICKED=null;
  if(!state) return;
  clearTimeout(state.timer);deviceSignInNearbyClose(state);
}
// Called on every route paint: a poll already waiting or in flight is left alone.
function deviceSignInNearbyStart(){
  if(!deviceSignInNearbyWanted()){ deviceSignInNearbyStop(); return; }
  if(NEARBY&&NEARBY.generation!==AUTH_GENERATION) deviceSignInNearbyStop();
  if(!NEARBY) NEARBY={generation:AUTH_GENERATION,timer:null,busy:false,stopped:false,card:null,requests:[]};
  if(NEARBY.timer===null&&!NEARBY.busy&&!NEARBY.stopped) void deviceSignInNearbyPoll(NEARBY);
}
async function deviceSignInNearbyPoll(state){
  if(NEARBY!==state||state.busy) return;
  clearTimeout(state.timer);state.timer=null;
  if(document.hidden) return;
  // Turned off in another tab.
  if(!deviceSignInNearbyOffered()){ deviceSignInNearbyStop(); return; }
  let reply=null,error=null;
  state.busy=true;
  try{ reply=await api("/auth/device-sign-ins/nearby"); }
  catch(e){ error=e; }
  state.busy=false;
  if(NEARBY!==state) return;
  let after=30;
  if(error){
    // An older server, or a sign-in that may not be asked: quiet until the tab
    // comes back to the foreground.
    if(error.status===401||error.status===403||error.status===404){ state.stopped=true;deviceSignInNearbyClose(state); return; }
  }else{
    deviceSignInNearbyOffer(state,Array.isArray(reply?.requests)?reply.requests:[]);
    if(reply?.poll_after==null){ state.stopped=true; return; }
    after=Math.max(1,Number(reply.poll_after)||10);
  }
  if(!document.hidden) state.timer=setTimeout(()=>{ state.timer=null;void deviceSignInNearbyPoll(state); },after*1000);
}
// One card at a time. The one on screen stays while it is still listed, so a
// poll never moves a button under the pointer.
function deviceSignInNearbyOffer(state,requests){
  state.requests=requests;
  if(deviceSignInNearbyMuted()){ deviceSignInNearbyClose(state); return; }
  const card=state.card;
  if(card){
    if(card.busy||card.message||requests.some(r=>r.id===card.request.id)) return;
    deviceSignInNearbyClose(state);
  }
  deviceSignInNearbyShow(state);
}
function deviceSignInNearbyNext(state){ return state.requests.find(r=>!NEARBY_REFUSED.has(r.id)&&Array.isArray(r.choices)); }
function deviceSignInNearbyShow(state){
  // A question already open on #/link-device is answered first.
  if(deviceSignInNearbyMuted()||LINK_DEVICE_CLAIM) return;
  const request=deviceSignInNearbyNext(state);
  if(!request) return;
  state.card={request,busy:false,message:"",error:"",timer:null};
  deviceSignInNearbyPaint(state.card);
}
// This request is done with; the next one listed takes its place.
function deviceSignInNearbyAdvance(state){
  deviceSignInNearbyClose(state);
  deviceSignInNearbyShow(state);
}
function deviceSignInNearbyClose(state){
  if(state.card) clearTimeout(state.card.timer);
  state.card=null;
  document.getElementById("nearby-signin")?.remove();
}
function deviceSignInNearbyHtml(card){
  if(card.message) return `<b>${esc(card.message)}</b>`;
  const off=card.busy?" disabled":"";
  return `<b>Signing in on ${esc(card.request.device||"this device")}?</b>
    <span class="meta">Pick the number shown on that device.</span>
    <div class="acts choices">${card.request.choices.map(n=>`<button type="button"${off} onclick="deviceSignInNearbyPick(${Number(n)})">${Number(n)}</button>`).join("")}</div>
    <div class="acts"><button type="button"${off} onclick="deviceSignInNearbyNotMe()">Not me</button></div>
    ${card.error?`<span class="meta err">${esc(card.error)}</span>`:""}`;
}
function deviceSignInNearbyPaint(card){
  let box=document.getElementById("nearby-signin");
  if(!box){
    box=document.createElement("div");box.id="nearby-signin";box.className="dvr-remind nearbycard";
    box.setAttribute("role","status");box.setAttribute("aria-live","polite");
    document.body.appendChild(box);
  }
  box.innerHTML=deviceSignInNearbyHtml(card);
}
// Retires this one request. With no other left to offer, the card stays away
// from this browser for ten minutes. The server is not told either way.
function deviceSignInNearbyNotMe(){
  const state=NEARBY,card=state?.card;
  if(!card||card.busy) return;
  NEARBY_REFUSED.add(card.request.id);
  if(!deviceSignInNearbyNext(state)){
    try{ localStorage.setItem(NEARBY_MUTE_KEY,String(Date.now()+NEARBY_MUTE_MS)); }catch(e){ void e; }
  }
  deviceSignInNearbyAdvance(state);
}
async function deviceSignInNearbyPick(number){
  const state=NEARBY,card=state?.card;
  if(!card||card.busy||card.message) return;
  const id=card.request.id;
  card.busy=true;card.error="";deviceSignInNearbyPaint(card);
  try{
    const request=await api(`/auth/device-sign-ins/${encodeURIComponent(id)}/claim`,{method:"POST",body:{number}});
    // The prompt was turned off or replaced meanwhile: nobody will be asked.
    if(NEARBY!==state){ linkDeviceDeny(request.id); return; }
    deviceSignInNearbyClose(state);
    linkDeviceOpen(request);
  }catch(e){
    if(NEARBY!==state||state.card!==card) return;
    card.busy=false;
    if(e.code==="sign_in_match_wrong") card.message="That number didn't match. Scan the code on that device instead.";
    else if(e.code==="sign_in_code_backoff"||e.status===429) card.message=linkDeviceProblem(e);
    else if(e.status===404||e.status===410){ NEARBY_REFUSED.add(id);deviceSignInNearbyAdvance(state); return; }
    else card.error=e.message;
    if(card.message){
      NEARBY_REFUSED.add(id);
      card.timer=setTimeout(()=>{ if(NEARBY===state&&state.card===card) deviceSignInNearbyAdvance(state); },6000);
    }
    deviceSignInNearbyPaint(card);
  }
}
document.addEventListener("visibilitychange",()=>{
  if(document.hidden){ if(NEARBY){ clearTimeout(NEARBY.timer);NEARBY.timer=null; } return; }
  if(NEARBY){ NEARBY.stopped=false;clearTimeout(NEARBY.timer);NEARBY.timer=null; }
  if(typeof TOKEN!=="undefined"&&TOKEN) deviceSignInNearbyStart();
});
// Device-local, beside the other device preferences (Remotes & devices).
function deviceSignInNearbyCard(){
  return setCard(`${cardHead("Nearby sign-in","Help a new device on your home network sign in to your account.")}
    ${togRow("device-signin-nearby","Offer to sign in nearby devices","Saved on this device.",deviceSignInNearbyOffered())}
    ${setCardFoot("saveDeviceSignInNearby")}`);
}
function saveDeviceSignInNearby(button){
  const on=/** @type {HTMLInputElement} */(document.getElementById("device-signin-nearby")).checked;
  try{ localStorage.setItem(NEARBY_OFF_KEY,on?"on":"off"); }
  catch(error){ toast("This device could not save the preference: "+error.message); return; }
  toast("Saved on this device");if(button)setCardSaved(button);
  deviceSignInNearbyStart();
}
