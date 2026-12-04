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
