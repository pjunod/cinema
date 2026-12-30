"use strict";
const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const vm=require('node:vm');
const path=require('node:path');
const root=path.resolve(__dirname,'../../crates/plurxd/src/web');
const generation='11111111-1111-4111-8111-111111111111';
const source={hdr:'dolby_vision',hdr_format:'Dolby Vision · Profile 7'};
function report(){return {generation,hdr10_enhanced:true,fel_contributed:true,
  applied_operations:['PolynomialReshape','LinearNlqResidual','RpuColorConversion','TargetMapping',{DisplayTargetMapping:{nits:1600}}]};}
function setup(){
  const context=vm.createContext({PLAYER:{deliveredRange:'hdr10',effectiveProcessing:report(),
    controlReporter:{bootstrap:{generation}},reasons:[]},displayIsHdr:()=>true,renderPlayerInfo:()=>{},console});
  vm.runInContext(fs.readFileSync(path.join(root,'detail/helpers.js'),'utf8'),context);
  vm.runInContext(fs.readFileSync(path.join(root,'detail/dynamic-range.js'),'utf8'),context);
  return context;
}
function badge(context){return context.playerRangeBadge(source);}
test('HDR10-E needs the accepted report and matching active generation; FEL stays detail',()=>{
  const context=setup(), result=badge(context);
  assert.equal(result.arrow,'HDR10-E');
  assert.match(result.aria,/Dolby Vision–enhanced HDR10/);
  assert.match(result.aria,/FEL used: yes/);
  context.PLAYER.effectiveProcessing.fel_contributed=false;
  assert.match(badge(context).aria,/FEL used: no/);
  assert.equal(badge(context).arrow,'HDR10-E');
});
test('source/preferences/plans, stale generations and unsupported wire values never award HDR10-E',()=>{
  for(const change of [
    p=>{p.effectiveProcessing=null;p.dolby_vision_hdr_processing=true;},
    p=>{p.controlReporter.bootstrap.generation='22222222-2222-4222-8222-222222222222';},
    p=>{p.controlReporter=null;},p=>{p.deliveredRange='dolby_vision';},p=>{p.deliveredRange='sdr';},
    p=>{p.effectiveProcessing.hdr10_enhanced='true';},p=>{p.effectiveProcessing.fel_contributed=undefined;},
    p=>{p.effectiveProcessing.applied_operations=[];},p=>{p.effectiveProcessing.generation='invalid';},
  ]){const context=setup();change(context.PLAYER);assert.doesNotMatch(badge(context).text,/HDR10-E/);}
});
test('clearing a failed/replaced/fallback/seek receipt restores ordinary HDR10',()=>{
  const context=setup();context.clearEffectiveProcessing(context.PLAYER);
  assert.equal(context.PLAYER.effectiveProcessing,null);
  assert.equal(badge(context).arrow,'HDR10');
});
test('the actual seek boundary clears processing before optional seek machinery',()=>{
  const context=setup();
  const sourceText=fs.readFileSync(path.join(root,'player/transport.js'),'utf8');
  const start=sourceText.indexOf('function beginPlaybackControlSeek(');
  const end=sourceText.indexOf('\nfunction ',start+1);
  vm.runInContext(sourceText.slice(start,end),context);
  // Only presentation is under test; the next unrelated seek helper is absent.
  assert.throws(()=>context.beginPlaybackControlSeek(context.PLAYER,42),/supersedePlaybackControlIntent is not defined/);
  assert.equal(context.PLAYER.effectiveProcessing,null);
  assert.equal(badge(context).arrow,'HDR10');
});

test('accepted current controls adopt late processing and omission clears the same generation',()=>{
  const context=setup();
  Object.assign(context,{window:{},CONTROL_CLIENT_ID:'client',
    stopPlaybackControl:()=>{},playbackOwnsAttachedMedia:()=>true,
    continueStoppingPlaybackControl:()=>false,settlePlaybackControlWaiters:()=>{},
    settlePlaybackControlAcknowledgement:()=>{},notePreparedDeadlineReply:()=>{},raisePlaybackSurface:()=>{},
    playbackSurfaceGeneration:()=>null,clientLog:()=>{},PlaybackPolicy:{isPauseGraceExpiry:()=>false}});
  class Reporter {
    constructor(options){this.bootstrap=options.bootstrap;this.exchange=options.onExchange;}
    start(){}
  }
  context.window.PlurxPlaybackControl={Reporter};
  context.PlurxPlaybackControl=context.window.PlurxPlaybackControl;
  const sourceText=fs.readFileSync(path.join(root,'player/directed-change.js'),'utf8');
  const start=sourceText.indexOf('function startPlaybackControl(');
  const end=sourceText.indexOf('async function openSession(',start);
  vm.runInContext(sourceText.slice(start,end),context);
  const p=context.PLAYER;
  p.effectiveProcessing=null;
  const reporter=context.startPlaybackControl(null,p,{generation});
  assert.ok(reporter);
  const exchange=(response,error=null,intent=0)=>reporter.exchange({request:{},response,error,
    capture:{owner:p.controlOwner,intentGeneration:intent}});
  p.enhancement={el_kind:'fel',active:[]};
  const pending={generation,stage:'preparing'};
  exchange({generation,enhancement_status:pending});
  exchange({generation});
  assert.equal(p.enhancementStatus.stage,'preparing');
  exchange({generation,effective_processing:{...report(),fel_contributed:false}});
  assert.equal(p.enhancementStatus.stage,'preparing');
  exchange({generation,effective_processing:report()});
  assert.equal(badge(context).arrow,'HDR10-E');
  assert.equal(p.enhancementStatus,null);
  exchange({generation});
  assert.equal(p.effectiveProcessing,null);
  exchange({generation,effective_processing:report()});
  p.controlIntentGeneration=1;
  exchange({generation});
  assert.equal(badge(context).arrow,'HDR10-E','obsolete intent cannot clear current authority');
  p.controlIntentGeneration=0;
  exchange({generation,effective_processing:{...report(),generation:'22222222-2222-4222-8222-222222222222'}});
  assert.equal(p.effectiveProcessing,null);
  exchange({generation,enhancement_status:pending});
  p.controlIntentGeneration=1;
  exchange({generation},null,1);
  assert.equal(p.enhancementStatus,null,'a fresh intent cannot inherit the old stage');
  exchange({generation,enhancement_status:pending},null,1);
  exchange(null,Object.assign(new Error('gone'),{status:410}),1);
  assert.equal(p.enhancementStatus,null,'the prepared stage retires with its control session');
});

// ---- Dolby Vision enhancement pills (StartResponse.enhancement) ----------
// A badge is the server's own work. Converting Profile 7 to 8.1 is what puts
// the dynamic metadata in front of this display; the file's own Dolby Vision
// handed over unchanged (native) has rows and no pill.
const convertedEnhancement={active:['DYN'],details:[
  {badge:'FEL',active:false,text:'FEL: not used for this play — the enhancement layer is dropped and this plays as Profile 8.1'},
  {badge:'RPU',active:false,text:'RPU: converted to Profile 8.1 — without the enhancement layer its reshaping is a pass-through; its dynamic metadata is DYN'},
  {badge:'DYN',active:true,text:'DYN: Dolby Vision dynamic metadata carried to the display in the converted Profile 8.1 stream'}]};
const nativeEnhancement={active:[],details:[
  {badge:'RPU',active:false,text:'RPU: delivered unchanged for the display to apply'},
  {badge:'DYN',active:false,text:'DYN: delivered unchanged for the display to apply'}]};
const processedEnhancement={active:['FEL','RPU','DYN'],requires_effective_processing:true,details:[
  {badge:'FEL',active:true,text:'FEL: full enhancement layer reconstructed into the picture'},
  {badge:'RPU',active:true,text:'RPU: polynomial reshaping applied by the server'},
  {badge:'DYN',active:true,text:'DYN: per-shot Dolby display mapping for a 1600-nit display by the server (L1 only)'}]};
function enhancementSetup(wire){
  const context=setup();
  vm.runInContext(fs.readFileSync(path.join(root,'player/measurements.js'),'utf8')
    .match(/^function esc\(s\)\{.*$/m)[0],context);
  Object.assign(context.PLAYER,{source:{...source,width:3840,height:2160},audio:[],curAudio:0});
  context.PLAYER.enhancement=context.playbackEnhancementFromWire(wire);
  return context;
}
const pills=context=>[...context.playerFactBadges()
  .matchAll(/<span class="vbadge enh"[^>]*>([^<]*)<\/span>/g)].map(m=>m[1]);
test('enhancement pills follow the dynamic-range chip, one per active badge, labels exact',()=>{
  const context=enhancementSetup(processedEnhancement);
  assert.deepEqual(pills(context),['FEL','RPU','DYN']);
  const html=context.playerFactBadges();
  assert.ok(html.indexOf('HDR10-E')<html.indexOf('vbadge enh'),'pills come after the range chip');
  const converted=enhancementSetup(convertedEnhancement);
  converted.PLAYER.effectiveProcessing=null;
  assert.deepEqual(pills(converted),['DYN'],'inactive enhancements get no pill and need no report');
  assert.doesNotMatch(converted.playerFactBadges(),/enhancement layer is dropped|pass-through/,
    'no reason text in the compact row');
  const native=enhancementSetup(nativeEnhancement);
  native.PLAYER.effectiveProcessing=null;
  assert.deepEqual(pills(native),[],'Dolby Vision handed to the display unchanged is not the server\'s work: no pill');
  const row=native.playerEnhancementRow(native.PLAYER);
  assert.equal(row.value,'None active');
  assert.deepEqual(row.note.split('\n'),nativeEnhancement.details.map(d=>d.text),'its rows still say what the display gets');
});
test('processed-HDR10 pills need a current, generation-matching effective_processing report',()=>{
  for(const change of [p=>{p.effectiveProcessing=null;},
    p=>{p.controlReporter.bootstrap.generation='22222222-2222-4222-8222-222222222222';},
    p=>{p.deliveredRange='dolby_vision';}]){
    const context=enhancementSetup(processedEnhancement);change(context.PLAYER);
    assert.deepEqual(pills(context),[]);
    assert.equal(context.playerEnhancementRow(context.PLAYER),null,'no enhancement row either');
  }
});
test('clearing the report (seek, fallback, replacement) hides the pills and the row',()=>{
  const context=enhancementSetup(processedEnhancement);
  assert.equal(pills(context).length,3);
  context.clearEffectiveProcessing(context.PLAYER);
  assert.deepEqual(pills(context),[]);
  assert.equal(context.playerEnhancementRow(context.PLAYER),null);
});
test('an empty active list or an absent field renders nothing extra',()=>{
  const empty=enhancementSetup({active:[],details:[{badge:'FEL',active:false,text:'FEL: not in this source'}]});
  assert.doesNotMatch(empty.playerFactBadges(),/vbadge enh/);
  const absent=enhancementSetup(undefined);
  assert.equal(absent.PLAYER.enhancement,null);
  assert.doesNotMatch(absent.playerFactBadges(),/vbadge enh/);
  assert.equal(absent.playerEnhancementRow(absent.PLAYER),null);
  assert.equal(enhancementSetup({active:['FEL']}).PLAYER.enhancement,null,'malformed wire is refused');
});
test('the Enhancement info row lists each details[].text on its own neutral line',()=>{
  const context=enhancementSetup(convertedEnhancement);
  const statsSource=fs.readFileSync(path.join(root,'player/stats.js'),'utf8');
  context.esc=value=>String(value??'');
  vm.runInContext(statsSource.slice(0,statsSource.indexOf('\n}\n',statsSource.indexOf('\nfunction playbackInfoWire('))+3),context);
  const row=context.playerEnhancementRow(context.PLAYER);
  const model=context.playbackInfoModel({kind:'T',methodKind:'T',state:'playing',source:{},sent:null,
    values:{enhancement:row.value},notes:{enhancement:row.note}});
  const group=model.pages.find(page=>page.id==='picture').groups.find(g=>g.title==='Dolby Vision');
  const rendered=group&&group.rows.find(r=>r.id==='enhancement');
  assert.ok(rendered,'the shared contract row reaches the web panel');
  assert.equal(rendered.label,'Enhancement');
  assert.equal(rendered.value,'DYN');
  assert.deepEqual(rendered.note.split('\n'),convertedEnhancement.details.map(d=>d.text));
  assert.equal(rendered.role,'','neutral, never warn/bad');
  assert.match(statsSource,/enhancement_note:enhancement\?enhancement\.note:null/,'telemetry carries the lines');
  const css=fs.readFileSync(path.join(root,'app.css'),'utf8');
  assert.match(css,/\.pi-v small\{[^}]*white-space:pre-line\}/);
  assert.match(css,/\.vbadge\.enh,\.vbadge\.tonemap\{[^}]*var\(--enhance\)/);
});
test('every session attach replaces the enhancement; prepared swaps adopt the successor own, never the predecessor one',()=>{
  const directed=fs.readFileSync(path.join(root,'player/directed-change.js'),'utf8');
  const start=directed.indexOf('function attachSession(');
  const attach=directed.slice(start,directed.indexOf('\nfunction ',start+1));
  assert.match(attach,/t\.enhancement=playbackEnhancementFromWire\(info\.enhancement\);/);
  assert.match(fs.readFileSync(path.join(root,'player/prepared-replacement.js'),'utf8'),
    /clearEffectiveProcessing\(p,enhancesPicture\);\n[^]*?p\.enhancement=state\.enhancement\|\|null;\n {2}p\.hls=state\.hls;/);
  assert.match(fs.readFileSync(path.join(root,'player/prepared-switch-measurement.js'),'utf8'),
    /p\.enhancement=predecessor\.enhancement\|\|null;/);
});
test('pills carry an aria-label; unknown-badge detail lines survive but never draw a pill',()=>{
  const wire={active:['FEL','XYZ','DYN'],details:[
    {badge:'FEL',active:true,text:'FEL: full enhancement layer reconstructed into the picture'},
    {badge:'DYN',active:true,text:'DYN: L1/L2/L8 dynamic metadata carried as HDR10+'},
    {badge:'XYZ',active:false,text:'XYZ: something a newer server explains'}]};
  const context=enhancementSetup(wire);
  assert.deepEqual([...context.PLAYER.enhancement.active],['FEL','DYN'],'no pill for an unknown badge');
  assert.deepEqual([...context.PLAYER.enhancement.details.map(d=>d.badge)],['FEL','DYN','XYZ']);
  context.PLAYER.effectiveProcessing=null;
  context.PLAYER.enhancement.requires_effective_processing=false;
  const html=context.playerFactBadges();
  assert.match(html,/class="vbadge enh" title="FEL: full enhancement layer reconstructed into the picture" aria-label="FEL: full enhancement layer reconstructed into the picture">FEL</);
  assert.match(html,/aria-label="DYN: L1\/L2\/L8 dynamic metadata carried as HDR10\+">DYN</);
  assert.doesNotMatch(html,/XYZ/);
  assert.equal(context.playerEnhancementRow(context.PLAYER).note.split('\n').pop(),
    'XYZ: something a newer server explains','the Playback info row keeps the unknown line');
  assert.equal(enhancementSetup({active:[],details:[{badge:7,active:true,text:'x'},
    {badge:'FEL',active:true,text:''}]}).PLAYER.enhancement.details.length,0,'malformed lines still drop');
  const unlabelled=enhancementSetup({active:['RPU'],details:[]});
  unlabelled.PLAYER.enhancement.requires_effective_processing=false;
  assert.match(unlabelled.playerFactBadges(),/aria-label="RPU">RPU</,'falls back to the badge name');
});
test('a prepared successor adopts the enhancement on its action, null when absent',()=>{
  const source_=fs.readFileSync(path.join(root,'player/prepared-replacement.js'),'utf8');
  assert.match(source_,/enhancement:typeof playbackEnhancementFromWire==="function"\?playbackEnhancementFromWire\(action\.enhancement\):null,/);
  const context=enhancementSetup(processedEnhancement);
  const adopted=context.playbackEnhancementFromWire(convertedEnhancement);
  assert.deepEqual([...adopted.active],['DYN']);
  assert.equal(context.playbackEnhancementFromWire(undefined),null,'absent on the successor is null');
  context.PLAYER.enhancement=adopted;
  context.PLAYER.effectiveProcessing=null;
  assert.deepEqual(pills(context),['DYN'],'an unprocessed successor still shows what it carries');
  const gated=enhancementSetup(processedEnhancement);
  gated.clearEffectiveProcessing(gated.PLAYER);
  assert.deepEqual(pills(gated),[],'FEL/RPU wait for a current effective_processing report');
});


test('current display-target mapping operation objects retain the accepted HDR10 report',()=>{
  const context=setup();
  context.PLAYER.effectiveProcessing.applied_operations.push({DisplayTargetMapping:{nits:1600}});
  assert.equal(badge(context).arrow,'HDR10-E');
  for(const operation of [{DisplayTargetMapping:{nits:100}}, {DisplayTargetMapping:{nits:'1600'}}, {DisplayTargetMapping:{nits:1600,other:1}}]) {
    context.PLAYER.effectiveProcessing.applied_operations=[operation];
    assert.equal(context.playerEffectiveProcessing(context.PLAYER),null);
  }
});


test('SDR-E uses only the current typed 100-nit conversion report and clears on seek',()=>{
  const context=setup(); const p=context.PLAYER;
  p.deliveredRange='sdr'; p.effectiveProcessing={...report(),hdr10_enhanced:false,sdr_processed:true,
    applied_operations:['RpuColorConversion','TargetMapping','Bt709Gamma24Conversion',{DisplayTargetMapping:{nits:100}}]};
  assert.equal(badge(context).arrow,'SDR-E'); assert.match(badge(context).aria,/BT.709 gamma 2.4, L1 only/);
  p.effectiveProcessing.creative_trims_applied=true; p.effectiveProcessing.applied_operations.splice(2,0,'CreativeTrimApplication');
  assert.equal(badge(context).arrow,'SDR-E'); assert.match(badge(context).aria,/BT.709 gamma 2.4, creative trims applied/);
  assert.doesNotMatch(badge(context).aria,/L1 only/);
  p.effectiveProcessing.creative_trims_applied=false; p.effectiveProcessing.applied_operations.splice(2,1);
  p.effectiveProcessing.creative_trims_partial=true;
  assert.equal(badge(context).arrow,'SDR-E'); assert.match(badge(context).aria,/BT.709 gamma 2.4, creative trims on some shots/);
  delete p.effectiveProcessing.creative_trims_partial;
  p.effectiveProcessing.applied_operations.pop(); assert.equal(badge(context).arrow,'SDR');
  p.effectiveProcessing.applied_operations.push({DisplayTargetMapping:{nits:100}});
  context.clearEffectiveProcessing(p); assert.equal(badge(context).arrow,'SDR');
});


test('processed enhancement pills follow the current execution window, not the initial snapshot',()=>{
  const context=enhancementSetup({...processedEnhancement,active:[],details:processedEnhancement.details.map(d=>({...d,active:false}))});
  assert.deepEqual(pills(context),['FEL','RPU','DYN']);
  let row=context.playerEnhancementRow(context.PLAYER);
  assert.match(row.note,/polynomial reshaping, RPU color conversion applied by the server/);
  assert.match(row.note,/per-shot Dolby display mapping for a 1600-nit display/);
  assert.doesNotMatch(row.note,/carried as HDR10|HDR10 has no Dolby Vision/);
  context.PLAYER.effectiveProcessing.fel_contributed=false;
  context.PLAYER.effectiveProcessing.applied_operations=['MmrReshape','RpuColorConversion','TargetMapping'];
  assert.deepEqual(pills(context),['RPU'],'inactive FEL and DYN from a later window cannot retain pills');
  row=context.playerEnhancementRow(context.PLAYER);
  assert.match(row.note,/no enhancement-layer detail/);
  assert.match(row.note,/MMR reshaping/);
  assert.match(row.note,/no per-shot Dolby display mapping applied/);
});

test('DYN details distinguish full, partial and absent creative trims on the current report',()=>{
  const context=enhancementSetup(processedEnhancement),p=context.PLAYER;
  assert.match(context.playerEnhancementRow(p).note,/L1 only/);
  p.effectiveProcessing.creative_trims_partial=true;
  assert.match(context.playerEnhancementRow(p).note,/creative trims on some shots/);
  p.effectiveProcessing.applied_operations.push('CreativeTrimApplication');
  const note=context.playerEnhancementRow(p).note;
  assert.match(note,/with the colourist's creative trims/);
  assert.doesNotMatch(note,/some shots|L1 only/);
});

for(const [mode,size] of [['slot','compact'],['slot','wide'],['full','wide']])test(`late processing refreshes the ${mode}/${size} watch facts and open dialog without replacing controls`,()=>{
  const context=enhancementSetup(processedEnhancement),p=context.PLAYER;
  const nodes=[{innerHTML:''},{innerHTML:''},{innerHTML:''}];
  const focused={id:'subtitle-generation-language'},ledger={innerHTML:'retained ledger'},dialog={open:true};
  let writes=0;
  for(const node of nodes){let html='';Object.defineProperty(node,'innerHTML',{get:()=>html,set:value=>{writes++;html=value;}});}
  Object.assign(context,{
    WATCH:{mode,size,accepted:true,page:{item:{kind:'movie',title:'The Beekeeper'},meta:{}}},pbPosSec:()=>0,
    document:{activeElement:focused,
      getElementById:id=>id==='watch-ledger'?ledger:id==='watch-details'?dialog:null,
      querySelectorAll:selector=>{
        assert.equal(selector,'#watch-title [data-watch-facts], #watch-band-title [data-watch-facts], #watch-details [data-watch-facts]');
        return nodes;
      }}
  });
  vm.runInContext(fs.readFileSync(path.join(root,'detail/watch-browser.js'),'utf8'),context);
  vm.runInContext(fs.readFileSync(path.join(root,'player/projection-chrome.js'),'utf8'),context);
  assert.match(context.watchTitleHtml(),/data-watch-facts/,'every title mirror exposes the narrow update mount');
  p.effectiveProcessing=null;
  context.renderPlayerInfo();
  nodes.forEach(node=>assert.doesNotMatch(node.innerHTML,/HDR10-E|vbadge enh/));
  p.effectiveProcessing=report();
  context.renderPlayerInfo();
  nodes.forEach(node=>{
    assert.match(node.innerHTML,/HDR10-E/);
    assert.deepEqual([...node.innerHTML.matchAll(/class="vbadge enh"[^>]*>([^<]+)/g)].map(m=>m[1]),['FEL','RPU','DYN']);
  });
  p.controlReporter.bootstrap.generation='22222222-2222-4222-8222-222222222222';
  context.renderPlayerInfo();
  nodes.forEach(node=>assert.doesNotMatch(node.innerHTML,/HDR10-E|vbadge enh/,'stale generation clears every mirror'));
  p.controlReporter.bootstrap.generation=generation;
  context.renderPlayerInfo();
  const previousWrites=writes;
  context.renderPlayerInfo();
  assert.equal(writes,previousWrites,'unchanged reports do not replace even the badge nodes');
  context.clearEffectiveProcessing(p);
  nodes.forEach(node=>assert.doesNotMatch(node.innerHTML,/HDR10-E|vbadge enh/));
  assert.equal(context.document.activeElement,focused);
  assert.equal(ledger.innerHTML,'retained ledger');
  assert.equal(dialog.open,true);
});

test('a deferred upgrade refusal explains only current inactive rows and clears with its receipt',()=>{
  const ordinary={active:['DYN'],details:[
    {badge:'FEL',active:false,text:'FEL: not used for this play'},
    {badge:'RPU',active:false,text:'RPU: converted reshaping is pass-through'},
    {badge:'DYN',active:true,text:'DYN: carried to the display'}]};
  const context=enhancementSetup(ordinary);
  const p=context.PLAYER;
  p.processingSkip={generation,reason:'the title is being measured'};
  const shown=context.playerEnhancement(p);
  assert.deepEqual([...shown.active],['DYN']);
  assert.equal(shown.details[0].text,'FEL: not used for this play — the title is being measured');
  assert.equal(shown.details[1].text,ordinary.details[1].text);
  p.processingSkip.generation='retired-generation';
  assert.equal(context.playerEnhancement(p).details[0].text,ordinary.details[0].text);
  p.processingSkip={generation,reason:'bad\nreason'};
  assert.equal(context.playerEnhancement(p).details[0].text,ordinary.details[0].text);
  p.processingSkip={generation,reason:'the title is being measured'};
  context.clearEffectiveProcessing(p);
  assert.equal(p.processingSkip,null);
  assert.equal(context.playerEnhancement(p).details[0].text,ordinary.details[0].text);
  p.enhancement=context.playbackEnhancementFromWire(processedEnhancement);
  const active=context.enhancementWithProcessingSkip(p.enhancement,{generation,reason:'old refusal'},generation);
  assert.deepEqual([...active.active],['FEL','RPU','DYN']);
  assert.equal(active.details[0].text,processedEnhancement.details[0].text);
});

test('Tone mapping pill follows current server telemetry and confirmed display mapping',()=>{
  const context=enhancementSetup(undefined),p=context.PLAYER;
  assert.match(context.playerFactBadges(),/>Tone mapping<\/span>/,'current HDR-to-HDR target mapping');
  p.effectiveProcessing=null;
  p.sessionId='active';
  p.health={id:'active',tone_map_peak_nits:1000,tone_map_peak_source:'cll'};
  assert.match(context.playerFactBadges(),/aria-label="Cinema is tone mapping this playback"/);
  for(const source of ['cll','mdcv','default']){
    p.health.tone_map_peak_source=source;
    assert.equal(context.playerToneMapping(p),true);
  }
  for(const health of [null,{id:'retired',tone_map_peak_nits:1000,tone_map_peak_source:'cll'},
    {id:'active',tone_map_peak_nits:0,tone_map_peak_source:'cll'},
    {id:'active',tone_map_peak_nits:'1000',tone_map_peak_source:'cll'},
    {id:'active',tone_map_peak_nits:1000,tone_map_peak_source:'unknown'}]){
    p.health=health;
    assert.doesNotMatch(context.playerFactBadges(),/>Tone mapping<\/span>/);
  }
  // VA-API/QSV/libplacebo map HDR to SDR with no peak: the session's flag
  // awards the pill, and its false is not overruled by a peak.
  p.health={id:'active',tone_mapped:true};
  assert.equal(context.playerToneMapping(p),true,'tone_mapped without a peak');
  p.health={id:'active',tone_mapped:false,tone_map_peak_nits:1000,tone_map_peak_source:'cll'};
  assert.equal(context.playerToneMapping(p),false,'the flag decides when present');
  p.health={id:'retired',tone_mapped:true};
  assert.equal(context.playerToneMapping(p),false,'another session\'s flag');
  p.health=null;
  p.deliveredRange='sdr';
  assert.equal(context.playerToneMapping(p),false,'HDR source and SDR delivery alone do not award the pill');
  p.deliveredRange='hdr10';p.effectiveProcessing=report();
  p.controlReporter.bootstrap.generation='22222222-2222-4222-8222-222222222222';
  assert.equal(context.playerToneMapping(p),false,'stale processing report');
  p.controlReporter.bootstrap.generation=generation;
  p.effectiveProcessing.applied_operations=['RpuColorConversion'];
  assert.equal(context.playerToneMapping(p),false,'reshaping alone is not target mapping');
});

test('closed playback info still samples attached session facts and repaints the tone-mapping pill',async()=>{
  const context=enhancementSetup(undefined),p=context.PLAYER;
  let requests=0,repaints=0;
  Object.assign(p,{sessionId:'active',effectiveProcessing:null});
  Object.assign(context,{
    playbackOwnsAttachedMedia:()=>true,observeDiagnosticPlayback:()=>{},
    document:{getElementById:()=>null},playbackWaitSurfaceLive:()=>false,
    playbackFileContextForPlayer:()=>({source_ref:{kind:'local'}}),
    api:async()=>{requests++;return {id:'active',tone_map_peak_nits:1000,tone_map_peak_source:'mdcv'};},
    performance:{now:()=>1},updateStats:()=>{},renderPlayerInfo:()=>{repaints++;},
    PI_PLAYER:{open:false},playbackInfoStripOn:()=>false,
  });
  const stats=fs.readFileSync(path.join(root,'player/stats.js'),'utf8');
  vm.runInContext(stats.slice(stats.indexOf('function statsStreamFormat('),stats.indexOf('function statsToneMapPeak(')),context);
  vm.runInContext(stats.slice(stats.indexOf('async function pollSessionHealth('),stats.indexOf('setInterval(()=>{ pollSessionHealth()')),context);
  await context.pollSessionHealth();
  assert.equal(requests,1);assert.equal(repaints,1);
  assert.equal(context.playerToneMapping(p),true);
  await context.pollSessionHealth();assert.equal(requests,1,'no extra background polling once facts are known');
  p.sessionId='successor';
  assert.equal(context.playerToneMapping(p),false,'retired session cannot award successor pill');
  await context.pollSessionHealth();assert.equal(requests,2,'successor needs its own facts');
});

test('a neutral prepared processing claim adopts only the current HDR10 execution receipt',()=>{
  const context=enhancementSetup({active:[],details:[],requires_effective_processing:true});
  context.PLAYER.effectiveProcessing=null;
  assert.equal(context.playerEnhancementRow(context.PLAYER),null);
  context.PLAYER.effectiveProcessing=report();
  assert.deepEqual(pills(context),['FEL','RPU','DYN']);
  assert.match(context.playerEnhancementRow(context.PLAYER).note,/full enhancement layer reconstructed/);
  assert.doesNotMatch(context.playerEnhancementRow(context.PLAYER).note,/not used|disabled/);
  context.PLAYER.effectiveProcessing={...report(),generation:'22222222-2222-4222-8222-222222222222'};
  assert.equal(context.playerEnhancementRow(context.PLAYER),null,'a stale receipt cannot populate the pending claim');
});

test('the rolling Dolby Vision report upgrades the current Profile 8.1 row and clears on ordinary media',()=>{
  const {PLAYER:p,playerEnhancementRow,playerRangeBadge}=setup();
  p.deliveredRange='dolby_vision';
  p.deliveredDvProfile=8;
  p.enhancement={active:['DYN'],details:[{badge:'DYN',active:true,text:'DYN: Dolby Vision metadata'}]};
  p.effectiveProcessing={generation,hdr10_enhanced:false,profile81_reconstructed:true,
    fel_contributed:true,applied_operations:['LinearNlqResidual','RpuColorConversion','TargetMapping']};
  assert.equal(playerEnhancementRow(p).value,'Profile 8.1 FEL');
  assert.notEqual(playerRangeBadge(source).arrow,'HDR10-E');
  p.effectiveProcessing.generation='22222222-2222-4222-8222-222222222222';
  assert.equal(playerEnhancementRow(p).value,'DYN');
  p.effectiveProcessing=null;
  assert.equal(playerEnhancementRow(p).value,'DYN');
});

test('a prepared Profile 8.1 successor keeps FEL, RPU and DYN once its report arrives, with no tone mapping',()=>{
  // Production 2026-11-23: the committed successor showed FEL · RPU · DYN, then its
  // first report collapsed the pills to FEL and added a false Tone mapping pill.
  const context=enhancementSetup({active:['FEL','RPU','DYN'],details:[
    {badge:'FEL',active:true,text:'FEL: full enhancement layer reconstructed into the Profile 8.1 picture'},
    {badge:'RPU',active:true,text:'RPU: reshaping applied by the server'},
    {badge:'DYN',active:true,text:'DYN: Dolby Vision dynamic metadata reaches the display'}]});
  const p=context.PLAYER;
  Object.assign(p,{deliveredRange:'dolby_vision',deliveredDvProfile:8,effectiveProcessing:null});
  assert.deepEqual(pills(context),['FEL','RPU','DYN'],'before the first report');
  p.effectiveProcessing={generation,hdr10_enhanced:false,profile81_reconstructed:true,fel_contributed:true,
    applied_operations:['RepresentationNormalization','PolynomialReshape','LinearNlqResidual','RpuColorConversion',
      'TargetMapping','MetadataAdaptation','Bt2020NclConversion','Main10Encoding','P81ContainerSignaling']};
  assert.deepEqual(pills(context),['FEL','RPU','DYN'],'the report confirms, it does not drop');
  assert.equal(context.playerToneMapping(p),false,'a Dolby Vision carrier is never display targeted');
  assert.doesNotMatch(context.playerFactBadges(),/>Tone mapping<\/span>/);
  assert.equal(context.playerEnhancementRow(p).value,'Profile 8.1 FEL');
  p.effectiveProcessing.applied_operations=p.effectiveProcessing.applied_operations.filter(op=>op!=='PolynomialReshape');
  assert.deepEqual(pills(context),['FEL','DYN'],'RPU follows the reshaping the report names');
});

test('a Profile 7 MEL title keeps the server MEL row when the report proves no full layer',()=>{
  const melRow={badge:'FEL',active:false,
    text:'MEL: minimal enhancement layer — it adds no picture detail; the Dolby grade is in the RPU'};
  const wire={...processedEnhancement,active:['RPU','DYN'],el_kind:'mel',
    details:[melRow,...processedEnhancement.details.slice(1)]};
  const context=enhancementSetup(wire);
  const p=context.PLAYER;
  assert.equal(p.enhancement.el_kind,'mel');
  p.effectiveProcessing={...report(),fel_contributed:false,
    applied_operations:['PolynomialReshape','RpuColorConversion','TargetMapping',{DisplayTargetMapping:{nits:1600}}]};
  const shown=context.playerEnhancement(p);
  assert.deepEqual([...shown.active],['RPU','DYN']);
  assert.equal(shown.details[0].text,melRow.text);
  assert.doesNotMatch(context.playerFactBadges(),/>FEL</);
  // A receipt that a full layer was composed still wins.
  p.effectiveProcessing=report();
  assert.match(context.playerEnhancement(p).details[0].text,/^FEL: full enhancement layer/);
  // A prepared successor's neutral snapshot has no rows; the MEL row still
  // comes from el_kind, never from a stale FEL sentence.
  p.effectiveProcessing={...report(),fel_contributed:false,
    applied_operations:['PolynomialReshape','RpuColorConversion','TargetMapping',{DisplayTargetMapping:{nits:1600}}]};
  for(const details of [[],[{badge:'FEL',active:true,text:'FEL: full enhancement layer reconstructed into the picture'}]]){
    p.enhancement=context.playbackEnhancementFromWire({...wire,active:[],details});
    assert.equal(context.playerEnhancement(p).details[0].text,melRow.text);
  }
  // An unknown kind is not carried.
  assert.equal(context.playbackEnhancementFromWire({...wire,el_kind:'xel'}).el_kind,null);
});
