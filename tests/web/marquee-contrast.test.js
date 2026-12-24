"use strict";
// WCAG 2.2 contrast for every text-on-surface pair the Marquee palette is used
// for (docs/clients/MARQUEE-DESIGN-CONTRACT.md §2: "fails under 4.5:1"). The
// values are read from the shipped core/theme.js, so a changed value is
// measured, not trusted. A pair that fails here means changing the value and
// recording old → new in docs/clients/MARQUEE-IMPLEMENTATION.md §6.
const {test}=require("node:test"),assert=require("node:assert/strict"),vm=require("node:vm"),fs=require("node:fs"),path=require("node:path");
const source=fs.readFileSync(path.join(__dirname,"../../crates/plurxd/src/web/core/theme.js"),"utf8");
const context=vm.createContext({localStorage:{getItem:()=>null,setItem:()=>{}},document:{documentElement:{dataset:{},style:{setProperty(){},removeProperty(){}}},getElementById:()=>null},window:{innerWidth:1440,matchMedia:()=>({matches:false,addEventListener(){}})}});
vm.runInContext(source,context);
const THEME=vm.runInContext("THEMES.marquee",context);
// An independent implementation, so the app's own themeContrast() is not the
// only thing vouching for itself.
function luminance(hex){
 assert.match(hex,/^#[0-9a-f]{6}$/i,"opaque hex colour "+hex);
 return [1,3,5].map(at=>parseInt(hex.slice(at,at+2),16)/255).map(v=>v<=.04045?v/12.92:Math.pow((v+.055)/1.055,2.4)).reduce((sum,v,i)=>sum+v*[.2126,.7152,.0722][i],0);
}
function ratio(a,b){const x=luminance(a),y=luminance(b);return (Math.max(x,y)+.05)/(Math.min(x,y)+.05);}
const TEXT=["--text","--muted","--prose","--text-3","--accent","--good","--warn","--bad","--info"];
const SURFACES=["--bg","--panel","--panel2"];
const INK=[["--btn-ink","--accent"],["--action-ink","--action-bg"]];
for(const mode of ["dark","light"]){
 test(`Marquee ${mode}: every text and status colour reads at 4.5:1 on every surface`,()=>{
  const palette=THEME[mode],failures=[];
  for(const fg of TEXT)for(const bg of SURFACES){
   const value=ratio(palette[fg],palette[bg]);
   if(value<4.5)failures.push(`${fg} ${palette[fg]} on ${bg} ${palette[bg]}: ${value.toFixed(2)}`);
  }
  for(const [fg,bg] of INK){
   const value=ratio(palette[fg],palette[bg]);
   if(value<4.5)failures.push(`${fg} ${palette[fg]} on ${bg} ${palette[bg]}: ${value.toFixed(2)}`);
  }
  assert.deepEqual(failures,[],failures.join("\n"));
 });
 test(`Marquee ${mode}: borders and the focus ring are visible against their surfaces`,()=>{
  const palette=THEME[mode];
  // A focus ring (the text accent) must reach 3:1 against every surface it
  // can sit on. A divider is decorative and is not held to a ratio.
  for(const bg of SURFACES)assert.ok(ratio(palette["--accent"],palette[bg])>=3,`focus ring on ${bg}`);
 });
}
test("the palette carries the contract's values exactly",()=>{
 // Contract §2, Cinema rows. If a value changes for contrast, change it here,
 // in theme.js and in the contract's execution log together.
 const contract={
  dark:{"--bg":"#0e0f13","--panel":"#16181d","--panel2":"#1f2128","--line":"#2d3039","--text":"#eeeff2","--muted":"#b0b3bc","--text-3":"#8a8e99","--accent":"#e8b04a","--action-bg":"#e8b04a","--action-ink":"#16181d","--good":"#4cc38a","--warn":"#f0b429","--bad":"#f2766b","--info":"#6ca8f0"},
  light:{"--bg":"#f7f8fa","--panel":"#ffffff","--panel2":"#eceef2","--line":"#dcdfe5","--text":"#1b1d23","--muted":"#555a66","--text-3":"#656a79","--accent":"#7a4f00","--action-bg":"#e0a12e","--action-ink":"#16181d","--good":"#18794e","--warn":"#8a5a00","--bad":"#c5312a","--info":"#1d5fbf"},
 };
 for(const mode of ["dark","light"])for(const [key,value] of Object.entries(contract[mode]))assert.equal(THEME[mode][key],value,`${mode} ${key}`);
});
// Shared rules fade some text with opacity and draw some badges on a wash of
// their own colour; both undo the ratios above, so each needs a Marquee rule
// for the same selector. The exceptions carry no text to read, or draw white
// text on the player's black chrome, where the ratio holds after the fade.
const css=fs.readFileSync(path.join(__dirname,"../../crates/plurxd/src/web/app.css"),"utf8").replace(/\/\*[\s\S]*?\*\//g,"");
const RULES=[...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].flatMap(([,selectors,body])=>selectors.split(/,(?![^(\[]*[)\]])/).map(sel=>[sel.trim().replace(/\s+/g," "),body.replace(/\s+/g," ")]));
const DECORATION=new Set([".railarrow",".shared-backdrop",".herobg",".picon",".clchip::after",".crumbs .sep",".pinfo .pimeta i",".vbadge.off .material-icon","[data-layout=catalog] .poster .artbox::before"]);
const ON_BLACK=new Map([[".lth-sub",.86],[".lth-tech",.78],[".lth-left",.86],[".lth-card small",.8],[".lth-hints",.62],["#pbqualitymode",.76],[".pinfo .pimeta",.82],[".pinfo p",.88]]);
test("no shared rule fades text or washes a badge in its own colour under Marquee",()=>{
 const has=(sel,what)=>RULES.some(([s,body])=>s.replace(":not([data-layout=marquee])","")==="[data-theme=marquee]"+(sel.startsWith("[data-layout")?"":" ")+sel&&what.test(body));
 const problems=[];let seen=0;
 for(const [sel,body] of RULES){
  if(/^:root|\[data-(theme|marquee)|disabled/.test(sel)||DECORATION.has(sel))continue;
  const fill=/background(?:-color)?: ?(?:linear-gradient\([^;]*)?var\(--accent\)/.test(body);
  if(fill&&(/(?:^|[ ;])color: ?(#fff|white)\b/i.test(body)||/button:hover$/.test(sel))&&!/--btn-ink/.test(body)){seen++;
   if(!has(sel,/(?:^|[ ;])color: ?var\(--btn-ink\)/))problems.push(sel+" writes white on the accent fill");
  }
  const fade=/(?:^|[ ;])opacity: ?(0?\.\d*[1-9]\d*)/.exec(body);
  if(fade){seen++;
   if(ON_BLACK.has(sel))assert.equal(Number(fade[1]),ON_BLACK.get(sel),sel+" changed; recheck it on black");
   else if(!has(sel,/opacity: ?1\b/))problems.push(sel+" fades its text to "+fade[1]);
  }
  const wash=/background(?:-color)?: ?color-mix\(in srgb, ?(var\(--[\w-]+\)|#\w+) [\d.]+%, ?transparent\)/.exec(body),colour=/(?:^|[ ;])color: ?([^;]+)/.exec(body);
  if(wash&&wash[1]!=="var(--text)"&&colour&&colour[1].includes(wash[1])){seen++;
   if(!has(sel,/background: ?(transparent|var\(--panel\))/))problems.push(sel+" washes "+wash[1]+" text in itself");
  }
 }
 assert.deepEqual(problems,[],problems.join("\n"));
 assert.ok(seen>=20,"only "+seen+" fading or washed rules found; the scan is not reading the stylesheet");
});
test("the Marquee rules stay inside the Marquee palette",()=>{
 // Another palette can use the Marquee layout, and keeps its own hero scrim.
 const scrim=RULES.filter(([sel])=>sel.endsWith(".mq-detail .herobg:after")).map(([sel,body])=>[sel.startsWith("[data-theme=marquee]"),/hero-scrim\) (\d+)%/.exec(body)[1]]);
 assert.deepEqual(scrim,[[false,"82"],[true,"88"]]);
});
test("the contrast helper agrees with published WCAG reference ratios",()=>{
 assert.equal(ratio("#000000","#ffffff").toFixed(2),"21.00");
 assert.equal(ratio("#777777","#ffffff").toFixed(2),"4.48");
 assert.equal(ratio("#767676","#ffffff").toFixed(2),"4.54");
});
