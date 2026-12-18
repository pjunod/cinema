"use strict";
// HDR10+ as an attribute of an HDR10 delivery (`delivered_hdr10plus`, beside
// `delivered_dynamic_range` as the Dolby Vision profile is beside
// "dolby_vision"). A copied HDR10+ title is HDR10+ on both sides, with no
// change arrow; a delivery that drops the metadata says HDR10+ → HDR10; a
// Dolby Vision title with generated metadata is delivered as HDR10+; with no
// answer, both sides stay the coarse grade they always were.
const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const vm=require('node:vm');
const path=require('node:path');
const web=path.resolve(__dirname,'../../crates/plurxd/src/web');

function badges(){
  const context=vm.createContext({PLAYER:{reasons:[]},console});
  vm.runInContext(fs.readFileSync(path.join(web,'detail/helpers.js'),'utf8'),context);
  vm.runInContext(fs.readFileSync(path.join(web,'detail/dynamic-range.js'),'utf8'),context);
  return context;
}
const hdr10plusTitle={hdr:'hdr10',hdr_format:'HDR10+'};
const dvTitle={hdr:'dolby_vision',hdr_format:'Dolby Vision · Profile 8 (HDR10-compatible)',dolby_vision:{profile:8}};

test('a copied or carried HDR10+ title is HDR10+ on both sides',()=>{
  const c=badges();
  for(const attribute of ['copied','carried']){
    const badge=c.dynamicRangeBadge(hdr10plusTitle,'hdr10',true,null,attribute);
    assert.equal(badge.arrow,null,attribute);
    assert.equal(badge.off,false,attribute);
    assert.match(badge.panel,/^Delivered HDR10\+ · /,attribute);
  }
});

test('a delivery that drops HDR10+ says so',()=>{
  const badge=badges().dynamicRangeBadge(hdr10plusTitle,'hdr10',true,null,'not_carried');
  assert.equal(badge.arrow,'HDR10');
  assert.equal(badge.text,'HDR10+ → HDR10');
  assert.equal(badge.off,true);
  assert.match(badge.panel,/HDR10\+ dynamic metadata not carried/);
});

test('generated HDR10+ on a Dolby Vision title is delivered as HDR10+',()=>{
  const badge=badges().dynamicRangeBadge(dvTitle,'hdr10',true,null,'generated');
  assert.equal(badge.arrow,'HDR10+');
  assert.match(badge.panel,/^Delivered HDR10\+ · /);
});

test('no answer, or one this client does not know, keeps the coarse grade',()=>{
  const c=badges();
  for(const attribute of [null,undefined,'bogus']){
    const badge=c.dynamicRangeBadge(hdr10plusTitle,'hdr10',true,null,attribute);
    assert.equal(badge.arrow,null,String(attribute));
    assert.match(badge.panel,/^Delivered HDR10 · /,String(attribute));
  }
  // The grade a decision branches on never changes.
  assert.equal(c.hdr10PlusLabelRange('hdr10','not_carried'),'hdr10');
  assert.equal(c.hdr10PlusLabelRange('sdr','copied'),'sdr');
  assert.equal(c.hdr10PlusLabelRange('hdr10','copied'),'hdr10plus');
});

// The Picture page's Source / Planned table, from the shipped stats.js.
function comparison(){
  const stats=fs.readFileSync(path.join(web,'player/stats.js'),'utf8');
  const end=stats.indexOf("\n}\n",stats.indexOf("\nfunction playbackInfoWire("))+3;
  const context=vm.createContext({esc:String,localStorage:{getItem:()=>null,setItem:()=>{}},console,
    hdr10PlusLabelRange:badges().hdr10PlusLabelRange});
  vm.runInContext(`${stats.slice(0,end)}
    this.api={playbackInfoSentStream,playbackInfoComparison};`,context);
  return context.api;
}
const copySent=(hdr10plus)=>({
  session:{kind:'hls',id:'s-1'},
  packaging:{value:'hls',basis:'planned'},container:{value:'fmp4',basis:'planned'},
  video:{action:{value:'copy',basis:'planned'},dynamic_range:{value:'hdr10',basis:'planned'},
    ...(hdr10plus?{hdr10plus:{value:hdr10plus,basis:'planned'}}:{})},
});
const rangeRow=(api,hdr10plus)=>{
  const sent=api.playbackInfoSentStream(copySent(hdr10plus),{kind:'hls',id:'s-1'});
  return api.playbackInfoComparison('C',{range:'HDR10+'},sent).picture.rows.find(row=>row.id==='range');
};

test('the Picture page draws no change for a copied HDR10+ title',()=>{
  const row=rangeRow(comparison(),'copied');
  assert.equal(row.source,'HDR10+');
  assert.equal(row.sent,'HDR10+');
  assert.equal(row.changed,false);
});

test('the Picture page marks a dropped HDR10+ as a change',()=>{
  const row=rangeRow(comparison(),'not_carried');
  assert.equal(row.sent,'HDR10');
  assert.equal(row.changed,true);
});
