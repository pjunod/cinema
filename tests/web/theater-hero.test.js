"use strict";
// The artwork behind theater's Home hero: the title's own backdrop, its show's
// for an episode, and the plain wash when there is neither.
const assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path"),vm=require("node:vm");
const {test}=require("node:test");
const source=fs.readFileSync(path.resolve(__dirname,"../../crates/plurxd/src/web/layouts/theater.js"),"utf8");
const start=source.indexOf("const THEATER_HERO_KINDS"),end=source.indexOf("// Each Home layout retains",start);
assert.ok(start>0&&end>start,"the hero's source is where this test reads it");
const context=vm.createContext({});
vm.runInContext(`const esc=s=>String(s).replaceAll("&","&amp;").replaceAll('"',"&quot;");
  const tok=u=>u+(u.includes("?")?"&":"?")+"token=t";
  const itemTitleHtml=it=>esc(it.title),exactWireId=it=>String(it.id),watchLine=()=>"",progressPct=()=>0,fmtDate=String;
  ${source.slice(start,end)}`,context);
const hero=item=>context.theaterHeroHtml(context.theaterHeroPick({hubs:{continue_watching:[item]}}));
const episode={id:12,kind:"episode",title:"Don't Touch That Dial",show_title:"WandaVision",season_number:1,episode_number:2,
  poster:"/api/v1/images/season.jpg?v=1",backdrop:null};

test("an episode is drawn over its show's backdrop",()=>{
  const html=hero({...episode,show_backdrop:"/api/v1/images/show-wide.jpg?v=1"});
  assert.match(html,/class="th-bg" style="background-image:url\(\/api\/v1\/images\/show-wide\.jpg\?v=1&amp;token=t\)"/);
  assert.doesNotMatch(html,/th-noart/);
});

test("a title's own backdrop comes first",()=>{
  const html=hero({...episode,backdrop:"/own.jpg",show_backdrop:"/show.jpg"});
  assert.match(html,/url\(\/own\.jpg/);
  assert.doesNotMatch(html,/show\.jpg/);
});

test("with neither, the hero keeps the wash and never stretches the poster",()=>{
  const html=hero(episode);
  assert.match(html,/class="th-hero th-noart"/);
  assert.doesNotMatch(html,/th-bg|season\.jpg/);
});
