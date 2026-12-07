"use strict";
// Settings → Account: the signed-in user's own Plex link (Plex source
// connector, docs/features/PLEX-SOURCE-CONNECTOR-API.md). Every user sees
// this card for their own account only; the server never returns a token.

function plexAccountCardHtml(state){
  const s=state||{};
  let pill="",body="";
  const pending=s.pending;
  if(s.linked){
    const problem=plexAccountProblem(s.last_error);
    pill=problem?`<span class="pill warn">link again · ${esc(s.username||"?")}</span>`:`<span class="pill ok">linked · ${esc(s.username||"?")}</span>`;
    // A server plays under this account wherever Plex shares it with this
    // account (T4c): one an administrator owns, or one shared with the
    // administrator who imported it, which plays for nobody without it.
    // Link again: the status carries the link and the new PIN together. The
    // code shows under the linked pill with no Cancel (DELETE would unlink
    // the live account); an unused PIN expires by itself.
    const relink=pending&&!pending.error?`<p class="sub">Go to <a href="${esc(pending.link_url)}" target="_blank" rel="noopener">plex.tv/link</a>, sign in, and enter this code:</p>
      <div class="traktcode" id="plexcode">${esc(pending.code)}</div>`:pending&&pending.error?`<p class="sub warn">${esc(pending.error)}</p>`:"";
    body=`${problem?`<p class="sub warn">${esc(problem)}</p>`:""}${relink}<p class="sub">A Plex server imported here plays under this account when Plex shares it with this account, so what you watch lands in your own Plex history. A server shared with the administrator who imported it plays for you only this way.</p>
      <div class="setfoot"><button class="${problem?"":"ghost "}sm" onclick="plexLink(this)">Link again</button> <button class="ghost sm" onclick="plexUnlink(this)">Unlink</button></div>`;
  }else if(pending&&!pending.error){
    pill=`<span class="pill">waiting for plex.tv</span>`;
    body=`<p class="sub">Go to <a href="${esc(pending.link_url)}" target="_blank" rel="noopener">plex.tv/link</a>, sign in, and enter this code:</p>
      <div class="traktcode" id="plexcode">${esc(pending.code)}</div>
      <div class="setfoot"><button class="ghost sm" onclick="plexUnlink(this)">Cancel</button></div>`;
  }else{
    const failed=pending&&pending.error?`<p class="sub warn">${esc(pending.error)}</p>`:"";
    body=`${failed}<p class="sub">Link your Plex account so Plex servers imported here that are also shared with you play under your own account and history. A server shared with the administrator who imported it plays for you only once you link.</p>
      <div class="setfoot"><button class="sm" onclick="plexLink(this)">Link Plex account</button></div>`;
  }
  return `<div class="card" id="plexaccountcard">${cardHead("Plex","Your own Plex account. Only you can use it.",pill)}${body}</div>`;
}
// The link's last problem, as the server records it (`last_error`), in
// words; an unknown value is shown as a generic problem, never raw.
function plexAccountProblem(lastError){
  if(!lastError) return "";
  if(lastError==="token_rejected") return "Plex no longer accepts this link. Link again to keep playing under your own Plex account.";
  return "Plex reported a problem with this link. Link again if playback under your account stops working.";
}
function plexAccountPanel(state){
  return plexAccountCardHtml(state)+(typeof ME!=="undefined"&&ME&&ME.is_admin?plexServersCardHtml(SETTINGS_DATA&&SETTINGS_DATA.plexServers):"");
}
function cachePlexAccount(value){ SETTINGS_DATA.plexAccount=value; return value; }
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

// Admins only: the servers the admin's own Plex account can reach, and which
// of them are imported as shared sources (docs/features/PLEX-SOURCE-CONNECTOR-API.md).
function plexServerRowHtml(v){
  const imp=v.import;
  const tags=[v.owned?"yours":"shared with you"];
  if(!v.online) tags.push("offline");
  let state="",action="";
  const id=esc(v.client_identifier);
  if(imp&&imp.state==="active"&&imp.token_rejected){
    // Plex rejects the import's sign-in: only the importing administrator
    // can refresh it; anyone else disconnects it, imports it again and
    // assigns its libraries again.
    state=`<span class="pill warn">sign-in rejected</span>`;
    action=imp.importer===false?`<span class="sub">Imported by another administrator: they can refresh it; anyone else disconnects it under <a href="#/settings/sharing">Settings → Sharing</a>, imports it again and assigns its libraries again.</span>`
      :`<button class="sm" onclick="plexServerRefresh(this,'${esc(imp.id)}')">Refresh</button>`;
  }else if(imp&&imp.state==="active"){
    state=`<span class="pill ok">imported</span>`;
    action=imp.importer===false?"":`<button class="ghost sm" onclick="plexServerRefresh(this,'${esc(imp.id)}')">Refresh</button>`;
  }else if(imp){
    state=`<span class="pill warn">${imp.rebuilt?"server was rebuilt":"disabled"}</span>`;
    action=`<button class="sm" onclick="plexServerImport(this,'${id}')">Import again</button>`;
  }else if(!v.connections){
    state=`<span class="pill">no secure connection</span>`;
  }else{
    action=`<button class="sm" onclick="plexServerImport(this,'${id}')">Import</button>`;
  }
  return `<div class="setrow"><div><b>${esc(v.name)}</b><p class="sub">${esc(tags.join(" · "))}</p></div><div>${state} ${action}</div></div>`;
}
function plexServersCardHtml(v){
  let body;
  if(!v) body=`<p class="sub">Loading…</p>`;
  else if(v.error==="plex_account_not_linked") body=`<p class="sub">Link your Plex account above to see its servers.</p>`;
  else if(v.error) body=`<p class="sub warn">${esc(v.error)}</p>`;
  else if(!v.servers.length) body=`<p class="sub">Your Plex account reaches no servers.</p>`;
  else body=v.servers.map(plexServerRowHtml).join("");
  return `<div class="card" id="plexserverscard">${cardHead("Your Plex servers","Import a server's libraries as a shared source. Servers shared with you play only for you.","")}${body}</div>`;
}
function paintPlexServers(){
  const el=document.getElementById("plexserverscard");
  if(el) el.outerHTML=plexServersCardHtml(SETTINGS_DATA&&SETTINGS_DATA.plexServers);
}
async function plexServersLoad(){
  try{ SETTINGS_DATA.plexServers=await api("/sharing/plex/servers"); }
  catch(e){ SETTINGS_DATA.plexServers={error:e.code==="plex_account_not_linked"?e.code:e.message}; }
  paintPlexServers();
}
async function plexServerImport(btn,clientIdentifier){
  if(btn) btn.disabled=true;
  try{ await api("/sharing/imports/plex",{method:"POST",body:{client_identifier:clientIdentifier}}); toast("Plex server imported"); }
  catch(e){ toast(e.message); }
  await plexServersLoad();
}
async function plexServerRefresh(btn,importId){
  if(btn) btn.disabled=true;
  try{ await api(`/sharing/imports/${encodeURIComponent(importId)}/plex/refresh`,{method:"POST"}); toast("Plex server refreshed"); }
  catch(e){ toast(e.message); }
  await plexServersLoad();
}
