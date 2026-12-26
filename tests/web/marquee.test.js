"use strict";
// Marquee is a choice beside the existing layouts and palettes
// (docs/clients/MARQUEE-DESIGN-CONTRACT.md §1, §8): defaults unchanged,
// selectable, persistent, independent, and an unknown id still opens Classic.
const {test}=require("node:test"),assert=require("node:assert/strict"),vm=require("node:vm"),fs=require("node:fs"),path=require("node:path");
const source=fs.readFileSync(path.join(__dirname,"../../crates/plurxd/src/web/core/theme.js"),"utf8");
function engine(initial={},options={}){
 const stored=new Map(Object.entries(initial)),vars=new Map(),root={dataset:{},style:{setProperty:(k,v)=>vars.set(k,v),removeProperty:k=>vars.delete(k)}};
 const media=query=>({matches:!!(options.media&&options.media(query)),addEventListener:()=>{}});
 const c=vm.createContext({localStorage:{getItem:k=>stored.has(k)?stored.get(k):null,setItem:(k,v)=>stored.set(k,v)},document:{documentElement:root,getElementById:()=>null},window:{innerWidth:options.width||1440,matchMedia:media}});
 vm.runInContext(source,c);return {c,stored,vars,root,run:code=>vm.runInContext(code,c),json:code=>JSON.parse(vm.runInContext(`JSON.stringify(${code})`,c))};
}
test("existing layouts and palettes keep their ids, order and defaults; Marquee is appended",()=>{
 const e=engine();
 assert.deepEqual(e.json("Object.keys(LAYOUTS)"),["classic","catalog","theater","meridian","marquee"]);
 assert.deepEqual(e.json("Object.keys(THEMES)"),["classic","terminal","noirr","meridian","amber","giallo","silver","void","vhs","paper","tide","panoptic","redline","panovic","copper","marquee"]);
 assert.equal(e.run("LAYOUTS.marquee.name"),"Marquee");assert.equal(e.run("THEMES.marquee.name"),"Marquee");
 assert.deepEqual(e.json("LAYOUTS.marquee.surfaces"),["desktop","mobile","tv"]);
 assert.equal(e.run("!!THEMES.marquee.darkOnly"),false,"Marquee has a light mode");
 assert.equal(e.root.dataset.layout,"classic");assert.equal(e.root.dataset.theme,"classic");
 assert.equal(e.vars.get("--accent"),"#6ea8fe","fresh install still opens Classic dark");
});
test("Marquee layout and palette are selectable, applied before paint and survive a restart",()=>{
 const first=engine({plurx_layout:"marquee",plurx_theme:"marquee",plurx_appearance:"dark"});
 assert.equal(first.root.dataset.layout,"marquee");assert.equal(first.root.dataset.theme,"marquee");assert.equal(first.root.dataset.mode,"dark");
 assert.equal(first.vars.get("--bg"),"#0e0f13");assert.equal(first.vars.get("--action-bg"),"#e8b04a");assert.equal(first.vars.get("--action-ink"),"#16181d");
 const restarted=engine(Object.fromEntries(first.stored));
 assert.equal(restarted.root.dataset.layout,"marquee");assert.equal(restarted.root.dataset.theme,"marquee");
 for(const surface of [{media:q=>q==="(pointer: none)"},{media:q=>q==="(pointer: coarse)"||q==="(hover: none)",width:390}]){
  assert.equal(engine({plurx_layout:"marquee"},surface).root.dataset.layout,"marquee","every surface runs Marquee");
 }
 const light=engine({plurx_theme:"marquee",plurx_appearance:"light"});
 assert.equal(light.root.dataset.mode,"light");assert.equal(light.vars.get("--bg"),"#f7f8fa");
 assert.equal(light.vars.get("--accent"),"#7a4f00","light text accent is accent-text");
 assert.equal(light.vars.get("--action-bg"),"#e0a12e","the filled action is the contract accent");assert.equal(light.vars.get("--action-ink"),"#16181d");
});
test("unknown or retired ids fall back silently to the existing defaults",()=>{
 for(const id of ["marquee2","Marquee","","plurx"]){
  const e=engine({plurx_layout:id,plurx_theme:id});
  assert.equal(e.root.dataset.layout,"classic",JSON.stringify(id));assert.equal(e.root.dataset.theme,"classic",JSON.stringify(id));
 }
 assert.equal(engine({plurx_layout:"plex"}).root.dataset.layout,"catalog","legacy migration unchanged");
});
test("layout, palette, appearance and poster size stay independent; leaving Marquee leaves no residue",()=>{
 const e=engine({plurx_layout:"marquee",plurx_theme:"classic",plurx_appearance:"light",plurx_iconsize:"l"});
 assert.equal(e.root.dataset.layout,"marquee");assert.equal(e.root.dataset.theme,"classic");assert.equal(e.vars.get("--poster"),"186px");
 e.stored.set("plurx_theme","marquee");e.run("applyTheme()");
 assert.equal(e.root.dataset.layout,"marquee");assert.equal(e.stored.get("plurx_appearance"),"light");assert.equal(e.vars.get("--poster"),"186px");
 assert.equal(e.vars.get("--info"),"#1d5fbf");assert.equal(e.vars.get("--text-3"),"#656a79");
 e.stored.set("plurx_layout","meridian");e.run("applyLayout()");assert.equal(e.root.dataset.theme,"marquee","layout change keeps the palette");
 e.stored.set("plurx_theme","classic");e.run("applyTheme()");
 assert.equal(e.vars.has("--text-3"),false,"--text-3 removed on leaving Marquee");
 const classic=engine({plurx_theme:"classic",plurx_appearance:"light"});
 const theme=vars=>new Map([...vars].filter(([key])=>key!=="--poster"));
 assert.deepEqual(theme(e.vars),theme(classic.vars),"Classic light restored exactly");
 e.stored.set("plurx_layout","classic");e.run("applyLayout()");assert.equal(e.root.dataset.layout,"classic");
});
test("information is blue in every palette, never a red or amber accent",()=>{
 // Transcode, Direct Stream and changed values draw in this role; an accent there reads as a fault.
 const e=engine(),failures=[];
 for(const id of e.run("Object.keys(THEMES)"))for(const mode of ["dark","light"]){
  e.stored.set("plurx_theme",id);e.stored.set("plurx_appearance",mode);e.run("applyTheme()");
  const info=e.vars.get("--info"),[r,g,b]=[1,3,5].map(at=>parseInt(info.slice(at,at+2),16));
  if(!(b>r&&b>g))failures.push(`${id}/${mode} ${info}`);
  for(const ground of ["--bg","--panel"])if(e.run(`themeContrast(${JSON.stringify(info)},${JSON.stringify(e.vars.get(ground))})`)<4.5)failures.push(`${id}/${mode} ${info} on ${ground}`);
 }
 assert.deepEqual(failures,[]);
});
test("every other palette resolves its action role exactly as before",()=>{
 const e=engine();
 for(const id of e.run("Object.keys(THEMES)").filter(id=>id!=="marquee"))for(const mode of ["dark","light"]){
  e.stored.set("plurx_theme",id);e.stored.set("plurx_appearance",mode);e.run("applyTheme()");
  const palette=e.run(`THEMES[${JSON.stringify(id)}][${JSON.stringify(mode)}]||THEMES[${JSON.stringify(id)}].dark`);
  assert.equal(palette["--action-bg"],undefined,id+" names no explicit action");
  const derived=e.run(`themeActionRole(THEMES[${JSON.stringify(id)}][${JSON.stringify(mode)}]||THEMES[${JSON.stringify(id)}].dark)`);
  assert.equal(e.vars.get("--action-bg"),derived.background,id+"/"+mode);assert.equal(e.vars.get("--action-ink"),derived.ink,id+"/"+mode);
 }
});
