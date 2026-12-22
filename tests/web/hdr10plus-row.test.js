"use strict";
// Playback info `HDR10+ metadata` row on the web: the server writes both
// sub-rows' text and the client pairs it with the contract's labels, refusing
// a row it cannot show whole.
const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const vm=require('node:vm');
const path=require('node:path');
const root=path.resolve(__dirname,'../../crates/plurxd/src/web');
const fields=require('../playback/playback-info-fields.json').fields;

function setup(hdr10plus){
  const context=vm.createContext({PLAYER:{hdr10plus,reasons:[]},displayIsHdr:()=>true,
    renderPlayerInfo:()=>{},console,PLAYBACK_INFO_FIELDS:fields});
  vm.runInContext(fs.readFileSync(path.join(root,'detail/helpers.js'),'utf8'),context);
  vm.runInContext(fs.readFileSync(path.join(root,'detail/dynamic-range.js'),'utf8'),context);
  return context;
}
const carried={delivered:{carried:true,text:"Re-encoded; each picture's metadata copied from the file into it"},
  for_display:{carried:false,text:'Unknown: this player cannot ask its display about HDR10+'}};

test('an HDR10+ title shows its row with the contract sub-row labels',()=>{
  const context=setup(carried);
  const row={...context.playerHdr10PlusRow(context.PLAYER)};
  assert.equal(row.value,carried.delivered.text);
  const lines=row.note.split('\n');
  assert.deepEqual(lines.map(l=>l.slice(0,l.indexOf(':'))),fields.find(f=>f.id==='hdr10plus_metadata').sub_rows);
  assert.equal(lines[1],'For the display: '+carried.for_display.text);
});

test('no row for any other title, or for a row it cannot show whole',()=>{
  assert.equal(setup(null).playerHdr10PlusRow(setup(null).PLAYER),null);
  const broken=setup({...carried,for_display:{carried:false,text:'bad\u0007'}});
  assert.equal(broken.playerHdr10PlusRow(broken.PLAYER),null);
});
