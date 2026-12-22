"use strict";
const {test}=require("node:test"),assert=require("node:assert/strict"),fs=require("node:fs"),vm=require("node:vm");
const model=fs.readFileSync("crates/plurxd/src/web/detail/preplay-selection.js","utf8");
const cards=fs.readFileSync("crates/plurxd/src/web/core/cards.js","utf8");
function declaration(source,name){
  const at=source.indexOf(`function ${name}(`);
  assert.ok(at>=0,`missing shipped ${name}`);
  return source.slice(at,source.indexOf("\n}",at)+2);
}
function line(source,name){
  const at=source.indexOf(`function ${name}(`);
  assert.ok(at>=0,`missing shipped ${name}`);
  return source.slice(at,source.indexOf("\n",at)+1);
}
function harness(){
  const context=vm.createContext({
    playbackFileContextForFile:file=>({source_ref:{file_id:file.id}}),
    playerMeta:item=>({title:item.title}),ME:null,
  });
  vm.runInContext([
    declaration(model,"playbackResumeMs"),declaration(model,"itemPageModel"),
    // fmtDate spans two lines; airYear is one.
    cards.slice(cards.indexOf("function fmtDate("),cards.indexOf("// The 4-digit year")),
    line(cards,"airYear"),declaration(cards,"itemSpanText"),
  ].join("\n"),context);
  return context;
}
function season(children,overrides={}){
  return {item:{id:7,library_id:1,kind:"season",title:"Season 1",year:2021,...overrides},files:[],children};
}
const ep=(n,air_date)=>({id:100+n,kind:"episode",title:`Episode ${n}`,air_date});

test("a season page names its first and last episodes' air dates",()=>{
  const c=harness();
  const p=c.itemPageModel("7",season([ep(2,"2022-01-16"),ep(1,"2021-11-14T00:00:00Z"),ep(3,null)]),[]);
  assert.deepEqual({...p.aired},{from:"2021-11-14",to:"2022-01-16"});
  assert.equal(c.itemSpanText(p),"Nov 14, 2021 – Jan 16, 2022");
});

test("a season that aired in one day shows that date",()=>{
  const c=harness();
  const p=c.itemPageModel("7",season([ep(1,"2020-03-20"),ep(2,"2020-03-20")]),[]);
  assert.equal(c.itemSpanText(p),"Mar 20, 2020");
});

test("a season without episode air dates keeps its year, and other kinds keep their years",()=>{
  const c=harness();
  const bare=c.itemPageModel("7",season([ep(1,""),ep(2,undefined)]),[]);
  assert.equal(bare.aired,null);
  assert.equal(c.itemSpanText(bare),"2021");
  const show=c.itemPageModel("5",{item:{id:5,library_id:1,kind:"show",title:"Show",year:2016},files:[],
    children:[{id:7,kind:"season",air_date:"2019-04-01"}]},[]);
  assert.equal(show.aired,null,"only a season derives air dates");
  assert.equal(c.itemSpanText(show),"2016–2019");
});
