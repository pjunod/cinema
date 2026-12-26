"use strict";
// ---- auth flows -----------------------------------------------------------
function clearLocalSession(expectedGeneration,notice){
  // A logout response can arrive after another sign-in. It belongs to the
  // captured bearer, never to whichever credential happens to be current now.
  if(expectedGeneration!==AUTH_GENERATION) return false;
  if(typeof PLAYER!=="undefined")PLAYER?._pgsOverlayCleanup?.();
  if(typeof textTranslationReset==="function")textTranslationReset();
  if(typeof sharedCaptionRetire==="function")sharedCaptionRetire("account ended");
  if(typeof translationReset==="function")translationReset();
  if(typeof cinemaRemoteRetire==="function")cinemaRemoteRetire(true);
  if(typeof cinemaRemoteRouteChanged==="function")cinemaRemoteRouteChanged();
  if(typeof sharingRetire==="function")sharingRetire();
  if(typeof sharedArtworkRetire==="function")sharedArtworkRetire();
  if(typeof sharedDecisionRetire==="function")sharedDecisionRetire();
  if(typeof bingeRetire==="function")bingeRetire();
  stopLiveTv().catch(()=>{});
  clearLibraryChannelDraft(true);
  LIBRARY_CHANNEL_TUNE.stop();
  if(READER) destroyReader(false);
  PAGE_RENDER_GENERATION++;
  clearInterval(PAGE_TIMER); PAGE_TIMER=null;
  if(typeof resetActivityWork==="function")resetActivityWork();
  ACTIVITY_SNAPSHOT=null; ACTIVITY_DETAIL_BUSY=0;
  Object.assign(ACTIVITY_DVR,{rows:[],next:null,loaded:false,error:null,loading:false,recent:[],attention:[],recentAt:0,recentError:null});
  clearTimeout(DVR_PAGE.historyTimer);Object.assign(DVR_PAGE,{selectedId:null,selected:null,events:[],pendingId:null,historyTimer:null});
  SETTINGS=null; TRAKT=null; TRAKT_EDIT=false; SETTINGS_TICKING=null; SETTINGS_DATA={};
  SETTINGS_LOADED.clear(); SETTINGS_LOADS.clear();
  LOGS_RUN=null; CLUSTER_LOGS_RUN=null;
  CLUSTER_LOADED=false; CLUSTER_LEAVING=false; forgetJoinToken();
  const protectedMain=document.getElementById("main"); if(protectedMain) protectedMain.innerHTML="";
  window.CinemaDiagnostics?.clear();
  TOKEN=null; AUTH_GENERATION++; ME=null;
  refreshClientErrorReporterAuth();
  AUTH_NOTICE=notice||"";
  if(!NATIVE_READER_BOOT) localStorage.removeItem("plurx_token");
  clearInterval(ACT_TIMER); ACT_TIMER=null; ACT_SHOWN=null; document.documentElement.classList.remove("working");
  clearInterval(DVR_REMINDER_TIMER); DVR_REMINDER_TIMER=null;
  DVR_DUE=[]; paintDvrReminder();
  if(typeof deviceSignInNearbyStop==="function")deviceSignInNearbyStop();
  if(NATIVE_READER_BOOT){ nativeReaderPost("session-ended"); return; }
  render();
  return true;
}
async function logout({revoke=true,notice=""}={}){
  const token=TOKEN, authGeneration=AUTH_GENERATION;
  if(SIGN_OUT_RUN&&SIGN_OUT_RUN.generation===authGeneration) return SIGN_OUT_RUN.promise;
  const enrollmentRevocation=typeof diagnosticRevokeEnrollment==="function"?diagnosticRevokeEnrollment(token):Promise.resolve();
  if(!revoke||!token){
    clearLocalSession(authGeneration,notice);
    return false;
  }
  // Keep the request bound to the origin and bearer selected at the click.
  // `api()` intentionally follows live session state, which is wrong for an
  // operation whose whole purpose is ending that exact state.
  const controller=new AbortController();
  const timer=setTimeout(()=>controller.abort(),5000);
  const run=(async()=>{
    let confirmed=false;
    try{
      await enrollmentRevocation;
      const response=await fetch(location.origin+API+"/auth/logout",{
        method:"POST",headers:{authorization:"Bearer "+token},signal:controller.signal
      });
      // This endpoint uses the authentication extractor, so 401 proves this
      // bearer no longer authorizes API access. A proxy-generated 403 does not.
      confirmed=response.ok||response.status===401;
    }catch(e){ void e; }
    finally{ clearTimeout(timer); }
    clearLocalSession(authGeneration,confirmed
      ?"Sign-out was confirmed by the server."
      :"Signed out on this device. The server could not confirm revocation.");
    return confirmed;
  })();
  SIGN_OUT_RUN={generation:authGeneration,promise:run};
  try{ return await run; }
  finally{ if(SIGN_OUT_RUN&&SIGN_OUT_RUN.promise===run) SIGN_OUT_RUN=null; }
}
let SERVER=null;   // last /server response (name, version, android_app, …)
// Last /features answer: the four section enable switches, readable by any
// signed-in user (the switches themselves live in admin-only /settings).
// null means "not known": every section is shown, which is what a server
// without the route — or one we could not reach — must keep getting.
/** @type {{live_tv?:boolean,recordings?:boolean,shared_libraries?:boolean,library_channels?:boolean}|null} */
let FEATURES=null;
async function loadFeatures(){
  try{
    const value=await api("/features");
    if(value&&typeof value==="object"&&!Array.isArray(value)) FEATURES=value;
  }catch(e){ void e; }   // keep the previous answer; null still shows everything
  return FEATURES;
}
// /features is the only source of truth for the nav: an admin's own settings
// carry the same switches, but mapping them here would be a second copy of the
// server's rule that could drift. cacheSettings() calls this after every
// settings read or save, so a switch the admin just flipped reaches their nav
// without a reload. Never rejects; repaints only when the answer changed.
async function refreshFeatures(){
  const before=JSON.stringify(FEATURES);
  const after=await loadFeatures();
  if(JSON.stringify(after)===before) return false;
  if(typeof layoutNavChanged==="function") layoutNavChanged();
  return true;
}
// The machine that served this page, named beside the logo on a cluster
// member, where every node answers under the one server name. Its hostname is
// for signed-in users only, so the sign-in page has no label. Behind a proxy
// this is the node that answered while the page loaded.
/** @type {string|null} */
let SERVER_NODE=null;
async function loadServerNode(){
  // An advertised address alone sets cluster_enabled, so the node itself says
  // whether it is a member; without that setting it cannot be one.
  if(!SERVER||!SERVER.cluster_enabled) return;
  try{
    const node=await api("/server/node");
    SERVER_NODE=node&&node.cluster_member===true&&typeof node.hostname==="string"?node.hostname:null;
  }catch(e){ void e; }   // a label only: without it the page is unchanged
}
function nodeLabelHtml(){
  return SERVER_NODE?`<span class="nodelabel" title="Served by ${esc(SERVER_NODE)}">${esc(SERVER_NODE)}</span>`:"";
}
async function boot(){
  // Before anything can build a /decision URL: the MediaCapabilities refinement
  // of PLAY_CAPS is async, and the server hears one capability answer per
  // session with no way to correct it afterwards. Awaiting here — ahead of even
  // the /server call — means the setup and login paths, which reach render()
  // without coming back through boot(), are covered too.
  try{ await PLAY_CAPS_READY; }catch(e){}
  let server;
  try{ server=await api("/server"); SERVER=server; }catch(e){
    document.getElementById("app").innerHTML=`<div class="center"><div class="card">Server unreachable.<button type="button" onclick="showDiagnostics()">Report a problem</button></div></div>`;
    markBootReady();
    if(NATIVE_READER_BOOT) nativeReaderPost("error","Cinema server unreachable.");
    return;
  }
  if(server.setup_required){
    if(NATIVE_READER_BOOT){ nativeReaderPost("error","Finish setting up this Cinema server before reading."); return; }
    return renderSetup(server);
  }
  if(!TOKEN){
    if(NATIVE_READER_BOOT){ nativeReaderPost("session-ended"); return; }
    return renderLogin(server);
  }
  try{ ME=await api("/me"); }catch(e){ return NATIVE_READER_BOOT?undefined:renderLogin(server); }
  if(typeof diagnosticProvisionForCurrentAccount==="function")void diagnosticProvisionForCurrentAccount();
  // Before the first chrome paint, so a disabled section never flashes in
  // the nav. Never throws: a failed read leaves every section showing.
  await Promise.all([loadFeatures(),loadServerNode()]);
  location.hash=location.hash||"#/";
  render();
}
function authShell(title, sub, fields, btn, onsubmit, showReport=true){
  document.getElementById("app").innerHTML=`<div class="center"><form class="card auth" id="af">
    <div class="logo" style="font-size:30px">${APP_NAME}</div>
    <h1>${title}</h1><p class="muted" style="margin-top:0">${sub}</p>
    ${fields}<div class="err" id="aerr"></div>
    <button style="width:100%;margin-top:16px" id="ab">${btn}</button>
    ${showReport?'<button type="button" onclick="showDiagnostics()">Help · Report a problem</button>':''}<div class="versionstamp">Version ${esc(buildLabel())}</div></form></div>`;
  document.getElementById("af").addEventListener("submit",async e=>{
    e.preventDefault(); const b=document.getElementById("ab"); b.disabled=true;
    try{ await onsubmit(); }catch(err){ document.getElementById("aerr").textContent=err.message; b.disabled=false; }
  });
}
// A link that needed a sign-in first is where the sign-in lands.
function postLoginHash(hash){
  return hash.startsWith("#/curator-consent?")||linkDeviceRoute(hash)?hash:"#/";
}
// Every way in (setup, password, another device) finishes here, on the answer
// shape `{token, user}`.
// `generation` is the one the request was sent under: a slower sign-in that
// lands after another finished must not replace its session.
async function completeSignIn(r,generation){
  if(generation!==AUTH_GENERATION) return false;
  deviceSignInStop();deviceSignInForget();
  if(typeof sharedArtworkRetire==="function")sharedArtworkRetire();
  if(typeof sharedDecisionRetire==="function")sharedDecisionRetire();
  if(typeof bingeRetire==="function")bingeRetire();
  TOKEN=r.token; AUTH_GENERATION++; AUTH_NOTICE=""; localStorage.setItem("plurx_token",TOKEN); ME=r.user;
  refreshClientErrorReporterAuth(); await Promise.all([loadFeatures(),loadServerNode()]); location.hash=postLoginHash(location.hash); render();
  return true;
}
// The password forms' way in. A late refusal is dropped too, once signed in; a
// wrong password also moves the generation (api() ends the empty session), so
// the test is the bearer, not the generation alone.
async function signInWith(request){
  const generation=AUTH_GENERATION;
  try{ await completeSignIn(await request(),generation); }
  catch(e){ if(generation===AUTH_GENERATION||!TOKEN) throw e; }
}
// The first account, and the one place a typo is unrecoverable from inside the
// product: there is no other admin to reset it and no email to recover to. A
// mistyped password here locks the owner out of their own server; the legacy
// direct-store console reset is deliberately refused because it cannot revoke
// daemon-local recovery proofs. Hence the confirm field, and
// hence the length check running here rather than only at the server: the
// server's "at least 8 characters" arrives as a red line under a form whose
// contents are already gone.
function renderSetup(){
  authShell("Welcome","Create your admin account to get started.",
    `<label for="u">Username</label><input id="u" autocomplete="username" required>
     <label for="p">Password</label><input id="p" type="password" autocomplete="new-password" required placeholder="at least 8 characters">
     <label for="p2">Confirm password</label><input id="p2" type="password" autocomplete="new-password" required placeholder="type it again">`,
    "Create account", async()=>{
      if(u.value.trim()==="") throw new Error("Pick a username.");
      if(p.value.length<8) throw new Error("Password must be at least 8 characters.");
      if(p.value!==p2.value){ p2.value=""; p2.focus(); throw new Error("Those two passwords don't match. Try again."); }
      await signInWith(()=>api("/setup",{method:"POST",body:{username:u.value.trim(),password:p.value}}));
    });
  markBootReady();
}
function renderLogin(){
  // The notice stays until a sign-in succeeds. Boot can paint this screen
  // twice for one expired credential (the ended session re-renders, then
  // boot's own catch does), and the second paint must still say why.
  const subtitle=AUTH_NOTICE||"Welcome back.";
  authShell("Sign in",esc(subtitle),
    `<label for="u">Username</label><input id="u" autocomplete="username" required>
     <label for="p">Password</label><input id="p" type="password" autocomplete="current-password" required>
     <details class="connectqr"><summary>Connect an app with a QR code</summary>
       <img src="/connect.svg?origin=${encodeURIComponent(location.origin)}" alt="QR code for ${esc(location.origin)}">
       <p>Scan this from the ${APP_NAME} iPhone, iPad, or Android app to add this server.</p>
       <p>The code contains only the server address. Sign in inside the app with your usual account.</p>
     </details>`,
    "Sign in", async()=>{
      await signInWith(()=>api("/auth/login",{method:"POST",body:{username:u.value.trim(),password:p.value,device:"Web"}}));
    },false);
  deviceSignInShow();
  markBootReady();
}
