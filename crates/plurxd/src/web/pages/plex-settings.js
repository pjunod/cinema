"use strict";
// Settings → Account: the signed-in user's own Plex link (Plex source
// connector, docs/features/PLEX-SOURCE-CONNECTOR-API.md). Every user sees
// this card for their own account only; the server never returns a token.

function plexAccountCardHtml(state){
  const s=state||{};
  let pill="",body="";
  const pending=s.pending;
  if(s.linked){
    pill=`<span class="pill ok">linked · ${esc(s.username||"?")}</span>`;
    const problem=s.last_error?`<p class="sub warn">${esc(s.last_error)}</p>`:"";
    body=`${problem}<p class="sub">Shared Plex servers you can reach play under this account, so what you watch lands in your own Plex history.</p>
      <div class="setfoot"><button class="ghost sm" onclick="plexUnlink(this)">Unlink</button></div>`;
  }else if(pending&&!pending.error){
    pill=`<span class="pill">waiting for plex.tv</span>`;
    body=`<p class="sub">Go to <a href="${esc(pending.link_url)}" target="_blank" rel="noopener">plex.tv/link</a>, sign in, and enter this code:</p>
      <div class="traktcode" id="plexcode">${esc(pending.code)}</div>
      <div class="setfoot"><button class="ghost sm" onclick="plexUnlink(this)">Cancel</button></div>`;
  }else{
    const failed=pending&&pending.error?`<p class="sub warn">${esc(pending.error)}</p>`:"";
    body=`${failed}<p class="sub">Link your Plex account to watch Plex servers that are shared with you, here in Cinema.</p>
      <div class="setfoot"><button class="sm" onclick="plexLink(this)">Link Plex account</button></div>`;
  }
  return `<div class="card" id="plexaccountcard">${cardHead("Plex","Your own Plex account. Only you can use it.",pill)}${body}</div>`;
}
function plexAccountPanel(state){ return plexAccountCardHtml(state); }
function cachePlexAccount(value){ if(typeof SETTINGS_DATA==="object"&&SETTINGS_DATA) SETTINGS_DATA.plexAccount=value; return value; }
function paintPlexAccount(){
  const el=document.getElementById("plexaccountcard");
  if(el) el.outerHTML=plexAccountCardHtml(SETTINGS_DATA&&SETTINGS_DATA.plexAccount);
}
// Poll only while a link is waiting for plex.tv.
function plexAccountPending(){ const p=SETTINGS_DATA&&SETTINGS_DATA.plexAccount&&SETTINGS_DATA.plexAccount.pending; return !!(p&&!p.error); }
async function plexLink(btn){
  if(btn) btn.disabled=true;
  try{ cachePlexAccount(await api("/plex/account/link",{method:"POST"})); paintPlexAccount(); }
  catch(e){ toast(e.message); if(btn) btn.disabled=false; }
}
async function plexUnlink(btn){
  if(btn) btn.disabled=true;
  try{ cachePlexAccount(await api("/plex/account",{method:"DELETE"})); paintPlexAccount(); }
  catch(e){ toast(e.message); if(btn) btn.disabled=false; }
}
async function plexAccountRefresh(){
  cachePlexAccount(await api("/plex/account")); paintPlexAccount();
}
