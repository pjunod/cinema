#!/usr/bin/env node
'use strict';
const assert=require('node:assert/strict');
const fs=require('node:fs');
const vm=require('node:vm');
const test=require('node:test');
const source=fs.readFileSync('crates/plurxd/src/web/pages/plex-settings.js','utf8');

function context(extra){
  const ctx={esc:v=>String(v).replace(/[&<>"']/g,c=>`&#${c.charCodeAt(0)};`),
    cardHead:(title,sub,tools)=>`<h2>${title}</h2>${tools||''}`,SETTINGS_DATA:{},toast:()=>{},...extra};
  vm.createContext(ctx);vm.runInContext(source,ctx);return ctx;
}

test('unlinked, pending, failed and linked states render the right action',()=>{
  const ctx=context();
  assert.match(ctx.plexAccountCardHtml({linked:false}),/Link Plex account/);
  const pending=ctx.plexAccountCardHtml({linked:false,pending:{code:'WXYZ',link_url:'https://plex.tv/link',expires_at_ms:1,error:null}});
  assert.match(pending,/WXYZ/);assert.match(pending,/plex\.tv\/link/);assert.match(pending,/Cancel/);
  const failed=ctx.plexAccountCardHtml({linked:false,pending:{code:'WXYZ',link_url:'https://plex.tv/link',error:'the code expired before it was entered'}});
  assert.match(failed,/code expired/);assert.match(failed,/Link Plex account/);assert.doesNotMatch(failed,/WXYZ/);
  const linked=ctx.plexAccountCardHtml({linked:true,username:'plex-person'});
  assert.match(linked,/linked · plex-person/);assert.match(linked,/Unlink/);
});

test('names and codes from the server are escaped',()=>{
  const ctx=context();
  const html=ctx.plexAccountCardHtml({linked:true,username:'<img src=x onerror=alert(1)>'});
  assert.doesNotMatch(html,/<img/);
});

test('link and unlink call only the caller\'s own routes and repaint',async()=>{
  const calls=[];const el={outerHTML:''};
  const ctx=context({api:async(url,req)=>{calls.push([url,req&&req.method]);return url.endsWith('/link')?{linked:false,pending:{code:'AB12',link_url:'https://plex.tv/link',error:null}}:{linked:false,pending:null};},
    document:{getElementById:id=>id==='plexaccountcard'?el:null}});
  await ctx.plexLink({disabled:false});
  assert.deepEqual(calls[0],['/plex/account/link','POST']);
  assert.match(el.outerHTML,/AB12/);assert.equal(ctx.plexAccountPending(),true);
  await ctx.plexUnlink({disabled:false});
  assert.deepEqual(calls[1],['/plex/account','DELETE']);
  assert.equal(ctx.plexAccountPending(),false);
});

test('admins see their Plex servers with the action each state allows',()=>{
  const ctx=context({ME:{is_admin:true}});
  ctx.SETTINGS_DATA.plexServers={servers:[
    {client_identifier:'aaa',name:'Home <b>',owned:true,online:true,connections:2,import:null},
    {client_identifier:'bbb',name:'Friend',owned:false,online:true,connections:1,import:{id:'11111111-1111-1111-1111-111111111111',state:'active',rebuilt:false}},
    {client_identifier:'ccc',name:'Old',owned:true,online:false,connections:1,import:{id:'22222222-2222-2222-2222-222222222222',state:'disabled',rebuilt:true}},
    {client_identifier:'ddd',name:'Plain',owned:true,online:true,connections:0,import:null}]};
  const html=ctx.plexAccountPanel({linked:true,username:'p'});
  assert.match(html,/Your Plex servers/);assert.match(html,/Home &#60;b&#62;/);
  assert.match(html,/plexServerImport\(this,'aaa'\)">Import</);
  assert.match(html,/imported/);assert.match(html,/plexServerRefresh\(this,'11111111/);
  assert.match(html,/server was rebuilt/);assert.match(html,/Import again/);
  assert.match(html,/no secure connection/);assert.match(html,/shared with you/);
  assert.doesNotMatch(context({ME:{is_admin:false}}).plexAccountPanel({linked:true}),/Your Plex servers/);
});

test('import posts the client identifier and reloads the list; an unlinked admin is told to link',async()=>{
  const calls=[];const el={outerHTML:''};
  const ctx=context({ME:{is_admin:true},document:{getElementById:id=>id==='plexserverscard'?el:null},
    api:async(url,req)=>{calls.push([url,req&&req.method,req&&req.body]);
      if(url==='/sharing/plex/servers'){const e=new Error('link first');e.code='plex_account_not_linked';throw e;}
      return {};}});
  await ctx.plexServerImport({disabled:false},'aaa');
  assert.equal(JSON.stringify(calls[0]),JSON.stringify(['/sharing/imports/plex','POST',{client_identifier:'aaa'}]));
  assert.equal(calls[1][0],'/sharing/plex/servers');
  assert.match(el.outerHTML,/Link your Plex account above/);
});

test('a link Plex rejects says so in words and offers Link again; the linked copy promises only what plays',()=>{
  const ctx=context();
  const rejected=ctx.plexAccountCardHtml({linked:true,username:'p',last_error:'token_rejected'});
  assert.match(rejected,/Plex no longer accepts this link/);assert.match(rejected,/plexLink\(this\)">Link again/);
  assert.match(rejected,/Unlink/);assert.doesNotMatch(rejected,/token_rejected/);
  const odd=ctx.plexAccountCardHtml({linked:true,username:'p',last_error:'<b>other'});
  assert.match(odd,/Plex reported a problem/);assert.doesNotMatch(odd,/<b>|other/);
  const healthy=ctx.plexAccountCardHtml({linked:true,username:'p'});
  assert.match(healthy,/pill ok/);assert.match(healthy,/Link again/);
  // Every server Plex shares with this account plays under it (T4c); one
  // shared with its importing administrator plays only this way.
  assert.match(healthy,/when Plex shares it with this account/);
  assert.match(healthy,/plays for you only this way/);
});

test('Link again on a linked account shows the PIN under the linked pill with no Cancel that would unlink',()=>{
  const ctx=context();
  const html=ctx.plexAccountCardHtml({linked:true,username:'p',last_error:'token_rejected',
    pending:{code:'WXYZ',link_url:'https://plex.tv/link',expires_at_ms:1}});
  assert.match(html,/link again · p/);assert.match(html,/id="plexcode">WXYZ</);assert.match(html,/plex\.tv\/link/);
  assert.doesNotMatch(html,/>Cancel</);assert.doesNotMatch(html,/waiting for plex\.tv/);
  assert.equal((html.match(/plexUnlink\(this\)/g)||[]).length,1);assert.match(html,/plexUnlink\(this\)">Unlink/);
  const failed=ctx.plexAccountCardHtml({linked:true,username:'p',pending:{error:'The code expired. Link again.'}});
  assert.match(failed,/pill ok/);assert.match(failed,/sub warn">The code expired/);assert.doesNotMatch(failed,/plexcode/);
});

test('an import whose sign-in Plex rejected asks its importer to refresh and anyone else to re-import',()=>{
  const ctx=context({ME:{is_admin:true}});
  const row=(importer)=>({client_identifier:'bbb',name:'Friend',owned:true,online:true,connections:1,
    import:{id:'11111111-1111-1111-1111-111111111111',state:'active',rebuilt:false,token_rejected:true,importer}});
  ctx.SETTINGS_DATA.plexServers={servers:[row(true)]};
  const mine=ctx.plexAccountPanel({linked:true,username:'p'});
  assert.match(mine,/sign-in rejected/);assert.match(mine,/plexServerRefresh\(this,'11111111/);
  ctx.SETTINGS_DATA.plexServers={servers:[row(false)]};
  const theirs=ctx.plexAccountPanel({linked:true,username:'p'});
  assert.match(theirs,/sign-in rejected/);assert.doesNotMatch(theirs,/plexServerRefresh/);assert.match(theirs,/#\/settings\/sharing/);assert.match(theirs,/disconnects it under/);assert.match(theirs,/assigns its libraries again/);
});
