"use strict";
// A title's artwork logo over its name: what the page is given, and when the
// logo may take the name's place. The picture itself is checked in a browser
// by title-logo.browser.cjs.
const assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path"),vm=require("node:vm");
const {test}=require("node:test");
const root=path.resolve(__dirname,"../../crates/plurxd/src/web");
const helpers=fs.readFileSync(path.join(root,"detail/helpers.js"),"utf8");
const context=vm.createContext({});
vm.runInContext(`const esc=s=>String(s).replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll('"',"&quot;");
  const tok=u=>u+(u.includes("?")?"&":"?")+"token=t";
  ${helpers}`,context);
const title=item=>context.itemTitleHtml(item);
const pixels=(...rows)=>rows.flatMap(([rgba,count])=>Array.from({length:count},()=>rgba).flat());

test("a title without a logo is exactly its escaped name",()=>{
  assert.equal(title({title:'Fast & "Loose"'}),"Fast &amp; &quot;Loose&quot;");
  assert.equal(title({title:"Heat",logo:null}),"Heat");
});

test("a logo is decoration over a name that stays in the page",()=>{
  const html=title({title:"Tom & Jerry",logo:'/api/v1/images/7-logo.png?v=2'});
  assert.match(html,/<span class="titlelogo-text">Tom &amp; Jerry<\/span>/);
  assert.match(html,/src="\/api\/v1\/images\/7-logo\.png\?v=2&amp;token=t"/);
  assert.match(html,/ alt="" /);
  assert.doesNotMatch(html,/has-logo/,"the name shows until the logo has loaded");
});

test("every layout draws its title through the same helper",()=>{
  for(const file of ["detail/preplay-selection.js","layouts/catalog.js","layouts/theater.js"])
    assert.match(fs.readFileSync(path.join(root,file),"utf8"),/<h1>\$\{itemTitleHtml\(it\)\}/,file);
  assert.match(fs.readFileSync(path.join(root,"layouts/theater.js"),"utf8"),/<h1 class="th-title">\$\{itemTitleHtml\(it\)\}<\/h1>/,"the Home hero");
});

test("a logo needs half its ink to stand out from the page",()=>{
  const white=[255,255,255,255],black=[0,0,0,255],clear=[255,255,255,20];
  const legible=(data,ground)=>context.titleLogoLegible(context.titleLogoInk(data),ground);
  assert.equal(legible(pixels([white,10]),0),true);
  assert.equal(legible(pixels([white,10]),1),false);
  assert.equal(legible(pixels([black,10]),0),false);
  assert.equal(legible(pixels([black,10]),1),true);
  assert.equal(legible(pixels([white,3],[black,7]),0),false,"mostly lost in the page");
  assert.equal(legible(pixels([white,5],[black,5]),0),true);
  assert.equal(legible(pixels([clear,10]),0),false,"a faint glow is not lettering");
  assert.equal(legible([],0),false);
});
