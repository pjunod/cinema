"use strict";
const assert=require('node:assert/strict');
const test=require('node:test');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');
const ROOT=path.resolve(__dirname,'../..');
const WEB=path.join(ROOT,'crates/plurxd/src/web');
const fixture=name=>JSON.parse(fs.readFileSync(path.join(__dirname,'fixtures/system-settings',name+'.json'),'utf8'));
const esc=value=>String(value??'').replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;').replaceAll("'",'&#39;');
test('Capacity controls preserve untouched fields and send explicit dirty choices only',()=>{
  const h=harness();
  const row=(key,initialMode,initialValue,mode,value)=>({
    dataset:{capacityRow:key,initialMode,initialValue},
    querySelector:selector=>({value:selector==='[data-capacity-mode]'?mode:value})
  });
  const untouched=row('hardware_sessions','legacy_ambiguous','2','legacy_ambiguous','2');
  assert.equal(JSON.stringify(h.resourceCapacityChanges([untouched])), '{}');
  const automatic=row('software_pool_threads','legacy_ambiguous','15','automatic','15');
  assert.equal(JSON.stringify(h.resourceCapacityChanges([untouched,automatic])), '{"software_pool_threads":{"mode":"automatic"}}');
  const zero=row('hardware_sessions','legacy_ambiguous','2','explicit','0');
  assert.equal(JSON.stringify(h.resourceCapacityChanges([zero])), '{"hardware_sessions":{"mode":"explicit","value":0}}');
  for(const value of ['', '-1', '1.5', '9007199254740992'])assert.throws(()=>h.resourceCapacityChanges([row('hardware_sessions','automatic','','explicit',value)]),/nonnegative whole-number/);
});
test('Capacity presentation distinguishes legacy intent and kind-specific zero without a feature switch',()=>{
  const h=harness();
  const html=h.resourceLimitsHtml({transcode_capacity_revision:7,transcode_capacity_settings:{
    hardware_sessions:{state:'legacy_ambiguous',stored_value:0},software_pool_threads:{state:'absent',stored_value:null}
  }});
  assert.match(html,/Hardware encoder sessions has an older saved value that needs a choice:<\/span> keep it as a limit or switch to Automatic/);
  assert.match(html,/A limit of 0 turns hardware encoding off/);
  assert.match(html,/does not turn software playback off/);
  assert.match(html,/Software transcoding budget: no node-local default has been saved as a cluster limit/);
  assert.match(html,/<option value="legacy_ambiguous" selected>Saved value · confirm<\/option>/);
  assert.match(html,/data-capacity-row="hardware_sessions" data-initial-mode="legacy_ambiguous" data-initial-value="0"/);
  assert.match(html,/data-capacity-row="software_pool_threads" data-initial-mode="automatic" data-initial-value=""/);
  assert.match(html,/id="system-capacity-form" data-revision="7"/);
  assert.match(html,/aria-label="Hardware encoder sessions limit" title="0 turns hardware encoding off\."/,'the zero meaning stays on the field');
  assert.match(html,/aria-label="Software transcoding budget limit" title="0 runs one saturating software job at a time; it does not turn software playback off/);
  // The number box shows only while a limit is set or a saved value awaits its choice.
  assert.doesNotMatch(html,/aria-label="Hardware encoder sessions limit"[^>]*hidden/);
  assert.match(html,/aria-label="Software transcoding budget limit"[^>]* hidden>/);
  assert.equal((html.match(/<button/g)||[]).length,1,'one Save for both limits');
  assert.doesNotMatch(html,/type="checkbox"|disabled|benchmark required/i);
  const automatic=h.resourceLimitsHtml({transcode_capacity_revision:7,transcode_capacity_settings:{hardware_sessions:{state:'automatic',stored_value:4},software_pool_threads:{state:'explicit',stored_value:0}}});
  assert.doesNotMatch(automatic,/no node-local default/,'automatic is not absent');
  assert.match(automatic,/A set limit is never overridden by Automatic/);
  assert.match(automatic,/data-capacity-row="software_pool_threads" data-initial-mode="explicit" data-initial-value="0"/);
  const legacySchema=h.resourceLimitsHtml({transcode_capacity_revision:null,transcode_capacity_settings:{hardware_sessions:{state:'explicit',stored_value:2}}});
  assert.match(legacySchema,/Provenance schema unavailable; saved legacy limits remain enforced/);
  assert.match(legacySchema,/data-revision=""/);
  assert.equal(h.resourceLimitsHtml({}),'');
});
test('Choosing Automatic hides the number box and marks the limits unsaved',()=>{
  const status={textContent:''},input={hidden:false},select={value:'automatic'};
  const row={querySelector:selector=>selector==='[data-capacity-mode]'?select:input};
  const h=harness({document:{getElementById:id=>id==='system-capacity-status'?status:null}});
  h.capacityChoiceChanged({closest:()=>row});
  assert.equal(input.hidden,true);
  assert.match(status.textContent,/Unsaved resource choice/);
  select.value='explicit';h.capacityChoiceChanged({closest:()=>row});
  assert.equal(input.hidden,false);
});
function harness(extra={}){
  const context={esc,fmtAgo:()=>"just now",systemAttentionHtml:()=>"",...extra};
  vm.createContext(context);
  vm.runInContext(fs.readFileSync(path.join(WEB,'pages/settings-system.js'),'utf8'),context);
  return context;
}
test('System renders approved card order and six factual disclosure states',()=>{
  const h=harness(),sys=fixture('macos'),html=h.systemPanel(sys);
  const names=['Versions','Transcoding','Additional media support','Playback performance','Storage','Logs'];
  for(let i=1;i<names.length;i++)assert.ok(html.indexOf(names[i-1])<html.indexOf(names[i]),names[i]);
  assert.equal((html.match(/data-capability=/g)||[]).length,6);
  assert.equal((html.match(/>Enabled<\/span>/g)||[]).length,6);
  assert.equal((html.match(/id="tone-map-census"/g)||[]).length,1,'one census owner');
  assert.doesNotMatch(html,/<details[^>]+\bopen\b/);
  assert.doesNotMatch(html,/On this node|managed transcode|7 days|Plurx package|Verified Plurx|Source launch|source-launch/);
  assert.ok(html.indexOf('Encoding preference')<html.indexOf('Hardware decoding'));
});
test('Every System card sits in the approved order, Transcoding beside Additional media support',()=>{
  const h=harness({SETTINGS_DATA:{settings:{transcode_capacity_revision:1,transcode_capacity_settings:{hardware_sessions:{state:'automatic'},software_pool_threads:{state:'automatic'}}}}});
  const html=h.systemPanel({...fixture('linux'),...admissionSys()},h.httpsSettingsMount(null));
  const order=['id="system-versions"','id="transcoder-card"','<h2>Additional media support</h2>','id="system-resources"','id="system-performance"','id="system-storage-card"','id="system-https"','id="system-logs"'];
  const at=order.map(marker=>html.indexOf(marker));
  assert.ok(at.every(index=>index>0),JSON.stringify(at));
  assert.deepEqual([...at].sort((a,b)=>a-b),at);
  assert.equal(html.slice(html.indexOf('id="transcoder-card"'),html.indexOf('<h2>Additional media support</h2>')).match(/<section/g).length,1,'nothing between Transcoding and Additional media support');
  for(const gone of ['Resource limits','Admission capacity','Resource ownership','Source launch verification'])assert.ok(!html.includes(gone),gone);
  assert.equal((html.match(/id="system-capacity-settings"/g)||[]).length,1,'the limits keep their own mount inside the card');
  assert.ok(html.indexOf('id="system-capacity-settings"')>html.indexOf('id="system-resources"'));
});
test('Versions uses server package pins independently from package verification',()=>{
  const h=harness(),sys=fixture('linux');
  sys.ffmpeg_support.required_package='9.7.2-6';
  sys.ffmpeg_support.expected_version='9.7.2-Jellyfin';
  const html=h.systemVersionsCard(sys);
  assert.match(html,/Jellyfin FFmpeg 9\.7\.2-6/);
  assert.match(html,/9\.7\.2-Jellyfin/);
  assert.doesNotMatch(html,/Required build verified/);
  assert.match(html,/not verified on this platform/);
});
test('Capability enablement follows configuration facts rather than acceptance wording',()=>{
  const h=harness(),sys=fixture('macos');
  sys.transcoding_facts[0].detail='VideoToolbox · acceptance still pending';
  sys.transcoding_facts[1].enabled=false;
  const html=h.transcoderCard(sys);
  assert.match(html,/data-capability="hardware_decoding"[^]*?>Enabled<\/span>/);
  assert.match(html,/data-capability="hardware_encoding"[^]*?>Disabled<\/span>/);
  assert.doesNotMatch(html,/verification incomplete/);
  const additional=h.systemAdditionalSupportCard(sys);
  assert.equal((additional.match(/>Available<\/span>/g)||[]).length,4);
  assert.doesNotMatch(additional,/>Enabled</);
});
test('Auto names the server-selected encoder in parentheses',()=>{
  const h=harness();
  for(const [name,encoder] of [['macos','Apple VideoToolbox'],['linux','Intel Quick Sync'],['unavailable','CPU']]){
    const sys=fixture(name);
    sys.hwaccel_pref='auto';sys.hwaccel_requested='auto';
    sys.encoder_selected=encoder;
    assert.ok(h.transcoderCard(sys).includes(`<option value="auto" selected>Auto (${encoder})</option>`));
  }
});
test('Unavailable media remains neutral Disabled without invented devices or timings',()=>{
  const h=harness(),html=h.systemPanel(fixture('unavailable'));
  assert.equal((html.match(/>Disabled<\/span>/g)||[]).length,6);
  assert.equal((html.match(/>Unavailable<\/span>/g)||[]).length,4);
  assert.match(html,/role="alert"/);
  assert.doesNotMatch(html,/>0\.00<|>NaN<|Graphics devices/);
});
test('Comparison separates incomplete and fallback work from completed measurements',()=>{
  const h=harness(),sys=fixture('linux');
  sys.transcoder_optimization.report={comparison:{version:1,status:'aborted',error:'Yielded to playback',cases:[{id:'case',label:'Real source'}],results:[
    {case_id:'case',backend:'software',decoder:'software',pipeline:'cpu',command:['-vf','<filter>'],completion:'complete',fallback:false,median_seconds:4.123,realtime_ratio:2.4,relative_to_cpu:1,cpu_percent:null},
    {case_id:'case',backend:'nvenc',completion:'complete',fallback:true,median_seconds:1.23,cpu_percent:0},
    {case_id:'case',backend:'qsv',completion:'unavailable',median_seconds:null,error:'No binding'}
  ]}};
  const html=h.systemPerformanceCard(sys);
  assert.match(html,/Comparison incomplete/);
  assert.match(html,/>4\.12<\/td>/);
  assert.match(html,/>Fallback<\/span>/);
  assert.doesNotMatch(html,/>1\.23<|Real-media tests complete|process CPU 0%|Intel VA-API/);
  assert.match(html,/2\.40× realtime/);
  assert.match(html,/1\.00× CPU baseline/);
  assert.match(html,/240 frames @ 24 fps \(10 seconds\)/);
  assert.match(html,/Warm-up \+ median of 3 runs/);
  assert.match(html,/H\.264 · 4 Mb\/s/);
  assert.match(html,/CPU decode · CPU processing/);
  assert.match(html,/&lt;filter&gt;/);
  assert.match(html,/<summary>Command<\/summary>/);
});
test('Collapsed logs never trigger initial or periodic reads',async()=>{
  const source=fs.readFileSync(path.join(WEB,'pages/cluster-troubleshooting.js'),'utf8');
  const fn=source.slice(source.indexOf('function refreshLogs(){'),source.indexOf('function refreshClusterLogs(){'));
  let count=0,open=false;
  const refresh=new Function('document','refreshLogStream',fn+';return refreshLogs;')({getElementById:()=>({open})},()=>{count++;return Promise.resolve();});
  await refresh();await refresh();assert.equal(count,0);
  open=true;await refresh();assert.equal(count,1);
});
test('Polling refreshes server facts while preserving an unsaved encoding preference',async()=>{
  const sys=fixture('macos'),latest=fixture('macos'),replaced=[];
  latest.transcoder_optimization={running:false};
  const field={value:'software',options:[{value:'auto'},{value:'software'},{value:'videotoolbox'}],focus(){this.focused=true;}};
  const status={textContent:''};
  const h=harness({settingsCurrent:()=>true,api:async()=>latest,SETTINGS_DATA:{sys},document:{activeElement:field,getElementById:id=>id==='node-hwaccel'?field:id==='node-hwaccel-status'?status:null}});
  h.replaceSystemCard=(id,html)=>replaced.push({id,html});
  await h.pollTranscoderOptimization(sys.node_id,1);
  assert.equal(field.value,'software');assert.equal(field.focused,true);
  assert.match(status.textContent,/Unsaved preference/);
  assert.deepEqual(replaced.map(item=>item.id),['system-versions','transcoder-card','system-performance']);
});
test('Pipeline columns reject duplicate measurements rather than choosing an arbitrary row',()=>{
  const h=harness(),sys=fixture('linux');
  sys.transcoder_optimization.comparison={status:'complete',cases:[{id:'case',label:'Real source'}],results:[
    {case_id:'case',backend:'nvenc',device_id:null,completion:'complete',fallback:false,median_seconds:2},
    {case_id:'case',backend:'qsv',device_id:'first-card',completion:'complete',fallback:false,median_seconds:3},
    {case_id:'case',backend:'qsv',device_id:'second-card',completion:'complete',fallback:false,median_seconds:4}
  ]};
  const html=h.systemPerformanceCard(sys),table=html.slice(html.indexOf('<table'),html.indexOf('</table>'));
  assert.match(table,/>2\.00<\/td>/);
  assert.doesNotMatch(table,/>0\.10<|>3\.00<|>4\.00</);
  assert.match(table,/See test details/);
  assert.match(html,/NVIDIA NVENC/);
  assert.match(html,/Intel Quick Sync/);
  assert.match(html,/VA-API/);
});

test('Unmeasured storage is one line that offers the measurement instead of claiming one is running',()=>{
  const h=harness(),sys=fixture('linux');
  sys.storage={ran:false,mounts:[],measured_at:null};
  const html=h.systemStorageCard(sys);
  assert.match(html,/<div class="system-flatrow"><span>Storage<\/span><span class="system-small muted">Not measured since this server started<\/span><button class="system-linkbtn" onclick="remeasureStorage\(this\)">Measure<\/button>/);
  assert.doesNotMatch(html,/measuring|<details|›|chevron/i);
  sys.storage={ran:true,mounts:[]};
  assert.match(h.systemStorageCard(sys),/No library locations to measure[^]*>Measure</);
});
test('Storage stays one line for one plain location and expands into a table only when it has more to say',()=>{
  const h=harness(),sys=fixture('linux');
  sys.storage={ran:true,measured_at:1,mounts:[{roots:['/media/movies'],read_bps:356e6}]};
  const one=h.systemStorageCard(sys);
  assert.match(one,/\/media\/movies <span class="system-value">356 Mb\/s<\/span> · measured just now/);
  assert.match(one,/>Measure again<\/button>/);
  assert.doesNotMatch(one,/<details|<table/);
  sys.storage.mounts[0].seek_ms=8.4;
  assert.match(h.systemStorageCard(sys),/<details id="system-storage">[^]*<th>Seek \(ms\)<\/th>[^]*>8\.4</,'a seek time needs the table');
  sys.storage={ran:true,measured_at:1,mounts:[{roots:['/media/movies'],read_bps:356e6},{roots:['/a','/b<c>'],read_bps:2462e6,temporary_file:true},{roots:['/archive'],read_bps:null,note:'No file <large> enough'}]};
  const many=h.systemStorageCard(sys);
  assert.match(many,/<details id="system-storage"><summary><span>Storage<\/span><span class="system-small system-warn">1 of 3 not measured<\/span>/);
  assert.doesNotMatch(many,/<details[^>]+\bopen\b/);
  assert.match(many,/<td>\/a, \/b&lt;c&gt;<div class="system-small muted">Measured with a temporary test file<\/div><\/td><td>2462<\/td><td>308<\/td>/);
  assert.match(many,/<td>\/archive<div class="system-small system-bad">No file &lt;large&gt; enough<\/div><\/td><td>—<\/td><td>—<\/td>/,'an unmeasured location is never a zero rate');
  assert.match(many,/onclick="remeasureStorage\(this\)">Measure again</);
  assert.doesNotMatch(many,/<th>Seek/);
  sys.storage.mounts.pop();
  assert.match(h.systemStorageCard(sys),/>2 locations · slowest 356 Mb\/s</);
});
test('Measuring from the one-line Storage card opens the table it produced',async()=>{
  const sys=fixture('linux'),data={sys};
  const table={attrs:{},setAttribute(name){this.attrs[name]=true;}};
  const card={querySelectorAll:()=>[],set outerHTML(html){assert.match(html,/<details id="system-storage">/);}};
  const document={getElementById:id=>id==='system-storage-card'?card:id==='system-storage'?table:null};
  const h=harness({SETTINGS_DATA:data,document,api:async()=>({ran:true,mounts:[{roots:['/a'],read_bps:1e8},{roots:['/b'],read_bps:2e8}]}),toast:()=>{}});
  await h.remeasureStorage({textContent:'Measure',disabled:false,closest:()=>null});
  assert.equal(table.attrs.open,true);
});
test('Storage remeasurement preserves open details and unsaved preference and rejects a different node',async()=>{
  const sys=fixture('macos'),data={sys},preference={value:'software'};
  const storage={ran:true,mounts:[]};
  let count=0,current;
  const card=open=>({
    details:[{open}],querySelectorAll(){return this.details;},
    set outerHTML(html){assert.match(html,/system-storage-card/);count++;current=card(false);}
  });
  current=card(true);
  const document={getElementById:id=>id==='system-storage-card'?current:id==='node-hwaccel'?preference:null};
  const h=harness({SETTINGS_DATA:data,document,api:async()=>storage,toast:()=>{}});
  await h.remeasureStorage({textContent:'Re-measure',disabled:false});
  assert.equal(sys.storage,storage);
  assert.equal(count,1);
  assert.equal(current.details[0].open,true,'the open Storage disclosure survives replacement');
  assert.equal(preference.value,'software','an unsaved encoding preference is not repainted');
  h.api=async()=>{data.sys=fixture('linux');data.sys.node_id='other-node';return {ran:false};};
  await h.remeasureStorage({textContent:'Re-measure',disabled:false});
  assert.equal(count,1);
  assert.notEqual(data.sys.storage.ran,false);
});

test('Reservations keep unknown task and memory peaks distinct from reserved minima',()=>{
  const h=harness();
  const card=owner=>h.systemResourcesCard({platform:'linux',resource_ownership:owner},null);
  const html=card({state:'available',unreconciled_custody:true,accounting:{held:2,unknown_held:1,used:{peak_memory_bytes:4096},managed_memory_peak_bytes:{state:'unknown',value:'unbounded'},managed_kernel_task_peak:{state:'unknown',value:'unbounded'},capacity:{kernel_tasks:{state:'known',value:20}},capacity_observation_age_ms:{state:'unknown',value:'first_sample'}}});
  assert.match(html,/<span>Reserved memory<\/span><span><span title="4,096 bytes">4 KiB<\/span>/);
  assert.match(html,/<span>Service history<\/span><span>Unknown<\/span>/);
  assert.match(html,/<span>Peak memory seen<\/span><span><span class="system-warn">Unknown<\/span> · unbounded/);
  assert.match(html,/<span>Peak kernel tasks seen<\/span><span><span class="system-warn">Unknown<\/span> · unbounded/);
  assert.match(html,/Other playback paths are outside this accounting/i);
  assert.match(html,/2 held · <span class="system-warn">1 uncertain<\/span> · <span class="system-warn">custody unresolved<\/span>/);
  assert.match(html,/<span class="system-warn">Unreconciled<\/span> · held and charged; only that job’s resources are withheld, everything else serves/);
  assert.doesNotMatch(html,/type="checkbox"|disabled|>0<|NaN|Admitting/);
  const missing=card({state:'accounting_unavailable',unreconciled_custody:null,accounting:null});
  assert.match(missing,/Accounting is unknown \(accounting unavailable\)/);
  assert.match(missing,/<span>Startup custody<\/span><span>Unknown<\/span>/);
  assert.match(missing,/Capacity is unavailable \(accounting unavailable\); no ceiling is implied/,'ownership facts still render without capacity');
  assert.doesNotMatch(missing,/Admitting|None held|>0</);
  const fenced=card({state:'available',unreconciled_custody:true,accounting:{held:1,unknown_held:1,used:{peak_memory_bytes:4096},native_overage_fenced:true}});
  assert.match(fenced,/owned operation exceeded its reserved resources/);
  assert.match(fenced,/custody and extra charge remain held/);
  assert.match(fenced,/counted direct reads/);
  assert.match(fenced,/Cannot admit · paused after an overage/);
  assert.doesNotMatch(fenced,/type="checkbox"|NaN|Admitting/);
  const planning=card({state:'available',accounting:{held:1,unknown_held:0,used:{peak_memory_bytes:8192},capacity:{},planning_metadata_held:1,planning_metadata_reserved_bytes:{state:'known',value:8192}}});
  assert.match(planning,/<span>Planning metadata<\/span><span>1 held roles · <span title="8,192 bytes">8 KiB<\/span> reserved, included above/);
  assert.match(planning,/cleanup records stay charged/);
  const planningWork=card({state:'available',planning:{metadata_owners:2,native_roles_held:1,original_tasks_pending:1,cleanup_requested:1,uncertain_native_owners:1}});
  assert.match(planningWork,/2 metadata owners · 1 native role held · 1 original task pending · 1 cleanup request · <span class="system-warn">1 uncertain native owner<\/span>/);
  const partial=card({state:'available',planning:{metadata_owners:2}});
  assert.match(partial,/2 metadata owners · <span class="system-warn">Unknown<\/span> native roles held/,'a missing planning count is Unknown, not zero');
  assert.doesNotMatch(partial,/0 native role/);
  const unavailable=card({state:'available',planning:null});
  assert.match(unavailable,/Planning work<\/span><span>Unavailable; no empty inventory is implied/);
  assert.doesNotMatch(unavailable,/0 metadata owners/);
  const unknownCounts=card({state:'available',accounting:{used:{},capacity:{}}});
  assert.match(unknownCounts,/<span class="system-warn">Unknown<\/span> held · <span class="system-warn">uncertain Unknown<\/span>/,'a missing reservation count is Unknown, not None held');
  assert.match(unknownCounts,/<span>Reserved memory<\/span><span><span class="system-warn">Unknown<\/span>/);
  assert.doesNotMatch(unknownCounts,/None held/);
  const older=h.systemResourcesCard({},null);
  assert.match(older,/<section class="card system-card" id="system-resources" hidden>/,'an older server with no limits yet shows nothing');
  assert.doesNotMatch(older,/Admitting|Cannot admit|Reservations/);
});
test('Reservations say whether video producers are isolated, and why not',()=>{
  const h=harness();
  const card=producer_containment=>h.systemResourcesCard({platform:'linux',resource_ownership:{state:'available',producer_containment}},null);
  assert.match(card({available:true,reason:null}),/<span>Process isolation<\/span><span>Available · supported video producers can run in bounded cgroups<\/span>/);
  const off=card({available:false,reason:'native containment requires <Landlock>'});
  assert.match(off,/<span>Process isolation<\/span><span>Off · video producers run as ordinary processes: native containment requires &lt;Landlock&gt;<\/span>/);
  assert.doesNotMatch(off,/<Landlock>|system-bad/);
  assert.match(card({available:false,reason:null}),/ordinary processes: <span class="system-warn">Unknown<\/span>/);
  assert.match(card({}),/<span>Process isolation<\/span><span><span class="system-warn">Unknown<\/span>/);
  assert.doesNotMatch(card(null),/Process isolation/,'an unprobed node claims nothing');
  assert.doesNotMatch(card(undefined),/Process isolation/,'an older server claims nothing');
});
test('macOS shows the limits and one line, not empty capacity tables',()=>{
  const h=harness();
  const html=h.systemResourcesCard({platform:'macos',resource_ownership:{state:'not_installed',accounting:null}},{transcode_capacity_revision:3,transcode_capacity_settings:{hardware_sessions:{state:'automatic'},software_pool_threads:{state:'automatic'}}});
  assert.match(html,/<h2>Resources<\/h2><span class="system-small muted">Not measured on macOS<\/span>/);
  assert.match(html,/data-capacity-row="hardware_sessions"/);
  assert.match(html,/resource ledger is Linux-only by design/);
  assert.doesNotMatch(html,/data-admission-dimension|system-resource-notice|Reservations|Admitting|Cannot admit/);
});


test('Copy cleanup reports actual held charge and preserves unavailable inventory',()=>{
  const h=harness();
  const card=copy_cleanup=>h.systemResourcesCard({platform:'linux',resource_ownership:{state:'available',copy_cleanup}},null);
  assert.doesNotMatch(card(undefined),/Copy cleanup|None held/,'an older server reports no inventory, and none is implied');
  assert.match(card(null),/data-resource="cleanup"><summary><span>Copy cleanup<\/span><span class="system-state "><span class="system-warn">Unknown<\/span>/);
  assert.match(card(null),/Copy cleanup details are unavailable; no empty inventory is implied/);
  assert.doesNotMatch(card(null),/None held|Still reserved/);
  assert.match(card([]),/<span>Copy cleanup<\/span><span>None held<\/span>/,'an empty inventory is said, under Reservations');
  assert.doesNotMatch(card([]),/data-resource="cleanup"/,'the row appears only when something is held');
  const html=card([{preparation_id:'prep<unsafe>',graph_id:'graph"unsafe',reason:'Process launch <unknown>',held_resources:{
    cpu_ns_per_second:750000001,peak_memory_bytes:4097,handles:7,processes:1,hardware_slots:0,tuner_slots:2,scratch_bytes:8193
  }}]);
  assert.match(html,/prep&lt;unsafe&gt;/);
  assert.match(html,/graph&quot;unsafe/);
  assert.match(html,/Process launch &lt;unknown&gt;/);
  // Exact integers; the readable size is only a secondary hint.
  for(const [label,value] of [['CPU','750,000,001 ns per second'],['Memory','4,097 bytes'],['Handles','7'],['Processes','1'],['Hardware slots','0'],['Tuner slots','2'],['Scratch storage','8,193 bytes']]){
    assert.ok(html.includes(`<span>${label}</span><span>${value}`),label);
  }
  assert.match(html,/750,000,001 ns per second<span class="muted"> · 0\.8 cores<\/span>/);
  assert.match(html,/1 held for reconciliation/);
  assert.match(html,/A restart alone does not release this charge/);
  assert.doesNotMatch(html,/<button|type="checkbox"|onclick|<unsafe>/);
  const retry=card([{preparation_id:'same',reason:'Child termination is pending another cleanup attempt',held_resources:{handles:3}}]);
  assert.match(retry,/pending another cleanup attempt/);
  assert.match(retry,/graph identity unavailable/);
  assert.match(retry,/<span>CPU<\/span><span><span class="system-warn">Unknown<\/span>/);
  assert.match(retry,/<span>Handles<\/span><span>3<\/span>/);
  assert.doesNotMatch(retry,/NaN|undefined/);
  const invalid=card([{preparation_id:'invalid',held_resources:{cpu_ns_per_second:Number.MAX_SAFE_INTEGER+1,peak_memory_bytes:-1}}]);
  assert.match(invalid,/<span>CPU<\/span><span><span class="system-warn">Unknown<\/span>/);
  assert.match(invalid,/<span>Memory<\/span><span><span class="system-warn">Unknown<\/span>/);
  assert.match(card([{preparation_id:'missing'}]),/<span>Handles<\/span><span><span class="system-warn">Unknown<\/span>/);
});

const known=value=>({state:'known',value});
const unknown=value=>({state:'unknown',value});
const GIB=1073741824;
function admissionSys(overrides={},extra={}){
  return {platform:'linux',node_id:'node-a',
    resource_limits:{available_threads:known(8),cpu_ns_per_second:known(8e9),memory_ceiling_bytes:known(31.3*GIB),open_file_ceiling:known(1048576),age_ms:0},
    resource_ownership:{state:'available',accounting:{held:0,unknown_held:0,used:{peak_memory_bytes:0},capacity_observation_age_ms:known(200),capacity:{cpu_ns_per_second:known(8e9),memory_bytes:known(Math.round(31.3*GIB)),handles:known(1048000),processes:known(4096),kernel_tasks:known(61440),scratch_bytes:known(212*GIB),hardware_slots:known(0),tuner_slots:known(0),...overrides}}},...extra};
}
const ALL_PATHS='direct play · shared-library direct play · software VOD · adaptive streams · work from other nodes · native packaging';
// A page with a live render generation, the card's parts in the document and an api().
function admissionPage(api,current=()=>true){
  const painted=[];
  const part=id=>({querySelectorAll:()=>[],set outerHTML(html){painted.push({id,html});}});
  const parts={'system-resources-verdict':part('system-resources-verdict'),'system-resources-facts':part('system-resources-facts')};
  const calls=[];
  const page=harness({PAGE_RENDER_GENERATION:5,settingsCurrent:current,queueMicrotask:fn=>fn(),
    document:{getElementById:id=>parts[id]||null},
    api:async path=>{calls.push(path);return api(path);}});
  return {page,painted,calls,last:id=>painted.filter(item=>item.id===id).at(-1)?.html};
}
const settle=()=>new Promise(resolve=>setImmediate(resolve));
const verdictOf=html=>html.slice(html.indexOf('id="system-resources-verdict"'),html.indexOf('id="system-capacity-settings"'));
test('Resources shows six measured ceilings with sources and admits',()=>{
  const h=harness(),html=h.systemResourcesCard(admissionSys(),null);
  assert.equal((html.match(/data-admission-dimension=/g)||[]).length,6);
  for(const text of ['8 cores','31.3 GiB','1,048,000','NOFILE limit minus files already open','4,096','61,440','212 GiB','8 threads','MemTotal','free space on the scratch volume'])assert.ok(html.includes(text),text);
  assert.match(verdictOf(html),/<span class="system-small system-good">✓ Admitting new work<\/span>/);
  assert.doesNotMatch(html,/system-resource-notice|system-state[^"]*">Unknown<|NaN|undefined/);
  assert.doesNotMatch(html,/hardware|tuner/i);
});
test('Resources names an unknown dimension in red and lists only the paths it blocks',()=>{
  const h=harness(),html=h.systemResourcesCard(admissionSys({memory_bytes:unknown('inaccessible')}),null);
  assert.match(verdictOf(html),/<span class="system-small system-bad">Cannot admit · memory unknown<\/span>/);
  assert.match(html,/data-admission-dimension="memory"><summary><span>Memory<\/span><span class="system-state system-bad">Unknown<\/span><\/summary><div class="system-detail"><div class="system-kv"><span>Why<\/span><span>could not be read \(inaccessible\)/);
  assert.match(html,/<div class="system-attention system-resource-notice" role="status"><strong>Memory is unknown, so this node refuses:<\/strong>/);
  assert.ok(html.includes(ALL_PATHS));
  const cpu=h.systemResourcesCard(admissionSys({cpu_ns_per_second:unknown('stale')}),null);
  assert.match(cpu,/Cannot admit · CPU unknown/);
  assert.match(cpu,/CPU is unknown, so this node refuses:<\/strong><p>software VOD · adaptive streams · work from other nodes · native packaging<\/p>/,'direct play reserves no CPU');
  const scratch=h.systemResourcesCard(admissionSys({scratch_bytes:unknown('inaccessible')}),null);
  assert.match(scratch,/refuses:<\/strong><p>work needing scratch space<\/p>/);
  assert.doesNotMatch(scratch,/Refused meanwhile<\/span><span>[^<]*direct play/);
  const two=h.systemResourcesCard(admissionSys({handles:unknown('unbounded'),scratch_bytes:unknown('inaccessible')}),null);
  assert.match(two,/Cannot admit · file handles, scratch storage unknown/);
  assert.match(two,/File handles and scratch storage are unknown, so this node refuses:<\/strong><p>direct play · [^<]*native packaging · work needing scratch space<\/p>/);
  assert.match(h.systemResourcesCard(admissionSys({handles:unknown('incomplete_tree')}),null),/cgroup view changed while sampling \(incomplete tree\)/);
});
test('Resources never says Admitting while the ledger cannot admit',()=>{
  const h=harness();
  const full=h.systemResourcesCard(admissionSys({scratch_bytes:known(0)}),null);
  assert.match(verdictOf(full),/Cannot admit · scratch storage exhausted/);
  assert.match(full,/data-admission-dimension="scratch"><summary><span>Scratch storage<\/span><span class="system-state system-bad">None free</);
  assert.match(full,/Scratch storage has nothing free, so this node refuses:/);
  assert.doesNotMatch(full,/Admitting/);
  const sys=admissionSys();
  sys.resource_ownership.accounting.native_overage_fenced=true;
  const fenced=h.systemResourcesCard(sys,null);
  assert.match(verdictOf(fenced),/Cannot admit · paused after an overage/);
  assert.match(fenced,/New native work is paused/);
  assert.doesNotMatch(fenced,/Admitting/);
});
test('An old sample is not shown as a green verdict',()=>{
  const h=harness(),sys=admissionSys();
  sys.resource_ownership.accounting.capacity_observation_age_ms=known(600000);
  const html=h.systemResourcesCard(sys,null);
  assert.match(verdictOf(html),/<span class="system-small muted">Admitting at last sample<\/span>/);
  assert.match(html,/Sampled 10 min ago; the node reads these again before each admission/);
  assert.doesNotMatch(html,/system-good|✓/);
  assert.match(h.systemResourcesCard(admissionSys(),null),/Sampled 0 s ago\.<\/p>/);
});
test('An unknown sample age is not a green verdict either',()=>{
  const h=harness();
  for(const age of [unknown('stale'),undefined,known(-1)]){
    const sys=admissionSys();sys.resource_ownership.accounting.capacity_observation_age_ms=age;
    const html=h.systemResourcesCard(sys,null);
    assert.match(verdictOf(html),/Admitting at last sample/,JSON.stringify(age));
    assert.doesNotMatch(html,/✓|system-good/);
    assert.match(html,/Sample age unknown/);
  }
  const sys=admissionSys();
  sys.resource_ownership.history={classes:2,recent_classes:null,latest:{phase:'steady',summary:{},age_ms:known('soon')}};
  const html=h.systemResourcesCard(sys,null);
  assert.match(html,/2 classes · <span class="system-warn">Unknown<\/span> recent · <span class="system-warn">Unknown<\/span>/);
  assert.doesNotMatch(html,/NaN|undefined/);
});
test('Resources claims no capacity without a ledger and is one muted line on macOS',()=>{
  const h=harness();
  const mac=h.systemResourcesCard(admissionSys({},{platform:'macos',resource_ownership:{state:'not_installed',accounting:null}}),null);
  assert.match(mac,/Not measured on macOS/);
  assert.doesNotMatch(mac,/data-admission-dimension|system-resource-notice|Admitting|Cannot admit/);
  const missing=h.systemResourcesCard({platform:'linux',resource_ownership:{state:'accounting_unavailable',accounting:null}},null);
  assert.match(missing,/Capacity unavailable/);
  assert.match(missing,/Capacity is unavailable \(accounting unavailable\); no ceiling is implied/);
  assert.doesNotMatch(missing,/Admitting|Cannot admit/);
  assert.match(h.systemResourcesCard({platform:'linux'},null),/ hidden>/);
});
const summaryReport={generated_unix:1764790000,window_seconds:3600,nodes:[
  {node_id:'node-a',reachable:true,admission:{can_admit:false,unknown_dimensions:['memory'],refusals_window:43,first_refusal_unix:1764789000,last_refusal_unix:1764789720}},
  {node_id:'node-b',reachable:true,admission:{can_admit:true,unknown_dimensions:[],refusals_window:99,first_refusal_unix:1,last_refusal_unix:2}},
],features:[]};
const featuresOnlyReport={generated_unix:1764790000,window_seconds:3600,nodes:[{node_id:'node-a',reachable:true,admission:{can_admit:false,unknown_dimensions:['memory']}}],features:[
  {id:'remote_placement',nodes:[
    {node_id:'node-a',outcomes:{admission_refused:500},outcomes_window:{placed:0,admission_refused:17},last_refusal_unix:1764789720,recent_refusals:[{unix:1764789720,reason:'admission_refused'},{unix:1764789000,reason:'admission_refused'},{unix:1764700000,reason:'admission_refused'}]},
    {node_id:'node-b',outcomes_window:{admission_refused:99},recent_refusals:[{unix:1764789999,reason:'admission_refused'}]}]},
  {id:'source_forward',nodes:[{node_id:'node-a',outcomes_window:{started:2,admission_refused:26},last_refusal_unix:1764789500,recent_refusals:[]}]},
  {id:'peer_fetch',nodes:[{node_id:'node-a',outcomes_window:{fetched:3},recent_refusals:[{unix:1764788000,reason:'failed'}]}]},
]};
test('Admission refusals read the per-node summary and fall back to feature windows',()=>{
  const h=harness();
  assert.equal(JSON.stringify(h.admissionClusterView(summaryReport,'node-a').refusals),'{"count":43,"since":1764789000}');
  // Fallback: windowed counts summed across features; the time is the oldest
  // admission refusal inside the window, else the cell's last refusal.
  assert.equal(JSON.stringify(h.admissionClusterView(featuresOnlyReport,'node-a').refusals),'{"count":43,"since":1764789000}');
  assert.equal(h.admissionClusterView(featuresOnlyReport,'node-c').refusals,null);
  assert.equal(h.admissionClusterView({nodes:[{node_id:'node-a',admission:{can_admit:true}}]},'node-a').refusals,null,'no fields, no line');
  assert.equal(h.admissionClusterView(null,'node-a'),null);
  const line=h.admissionRefusalsHtml({count:43,since:1764789000},1764789000*1000);
  assert.match(line,/^Seen since \d\d:\d\d · 43 refusals\. <a href="#\/settings\/cluster\/cluster-features">Show recent refusals<\/a>$/);
  assert.match(h.admissionRefusalsHtml({count:1,since:1764789000},(1764789000+3*86400)*1000),/^Seen since \S+ \d+ \d\d:\d\d · 1 refusal\./,'an earlier day names the date');
});
test('The cluster verdict overrides a local sample that reads every dimension',async()=>{
  for(const report of [summaryReport,featuresOnlyReport]){
    const {page,painted,calls,last}=admissionPage(()=>report);
    const first=page.systemResourcesCard(admissionSys(),null);
    assert.match(first,/✓ Admitting new work/,'before the cluster answers');
    await settle();
    assert.deepEqual(calls,['/cluster/features']);
    assert.deepEqual([...new Set(painted.map(item=>item.id))],['system-resources-verdict','system-resources-facts'],'the limits mount is never repainted by the cluster');
    assert.match(last('system-resources-verdict'),/Cannot admit · memory unknown/);
    assert.doesNotMatch(last('system-resources-verdict'),/Admitting/);
    const facts=last('system-resources-facts');
    assert.match(facts,/Memory is unknown, so this node refuses:/);
    assert.match(facts,/The cluster’s last read of this node found memory unknown/);
    assert.match(facts,/id="system-admission-refusals">Seen since [^<]+· 43 refusals/);
    assert.match(page.systemResourcesCard(admissionSys(),null),/Cannot admit · memory unknown/,'a repaint in the same generation keeps the cluster view');
    assert.deepEqual(calls,['/cluster/features'],'one read per render generation');
  }
  const {page,last}=admissionPage(()=>({nodes:[{node_id:'node-a',admission:{can_admit:false,unknown_dimensions:[]}}],features:[]}));
  page.systemResourcesCard(admissionSys(),null);
  await settle();
  assert.match(last('system-resources-verdict'),/Cannot admit · reported by the cluster/);
  assert.match(last('system-resources-facts'),/The cluster reports that this node cannot admit\./);
});
test('An absent endpoint or a page that moved on leaves the local card alone',async()=>{
  const absent=admissionPage(()=>{const error=new Error('Not Found');error.status=404;throw error;});
  const html=absent.page.systemResourcesCard(admissionSys({memory_bytes:unknown('inaccessible')}),null);
  await settle();
  assert.deepEqual(absent.painted,[]);
  assert.doesNotMatch(html,/system-admission-refusals|Seen since/,'no counts without the endpoint');
  const moved=admissionPage(()=>summaryReport,()=>false);
  moved.page.systemResourcesCard(admissionSys(),null);
  await settle();
  assert.deepEqual(moved.painted,[]);
});
test('Limits arriving or saving repaint only their own mount',async()=>{
  const mount={innerHTML:''},card={hidden:true},toasts=[];
  const settings={transcode_capacity_revision:4,transcode_capacity_settings:{hardware_sessions:{state:'explicit',stored_value:2},software_pool_threads:{state:'automatic'}}};
  const h=harness({document:{getElementById:id=>id==='system-capacity-settings'?mount:id==='system-resources'?card:null}});
  h.paintResourceLimits(settings);
  assert.match(mount.innerHTML,/data-capacity-row="hardware_sessions" data-initial-mode="explicit" data-initial-value="2"/);
  assert.equal(card.hidden,false,'an older server without ownership still shows its limits');
  const row=(key,initialMode,initialValue,mode,value)=>({dataset:{capacityRow:key,initialMode,initialValue},querySelector:selector=>({value:selector==='[data-capacity-mode]'?mode:value})});
  let request,cached;
  const form={dataset:{revision:'4'},querySelectorAll:()=>[row('hardware_sessions','explicit','2','explicit','3'),row('software_pool_threads','automatic','','automatic','')]};
  const saved={...settings,transcode_capacity_revision:5};
  const page=harness({PAGE_RENDER_GENERATION:1,settingsCurrent:()=>true,toast:message=>toasts.push(message),cacheSettings:value=>{cached=value;},
    api:async(path,options)=>{request={path,...options};return saved;},
    document:{getElementById:id=>id==='system-capacity-form'?form:id==='system-capacity-settings'?mount:id==='system-resources'?card:null}});
  await page.saveResourceCapacity({disabled:false});
  assert.equal(request.path,'/settings/transcode-capacity');
  assert.equal(JSON.stringify(request.body),'{"expected_revision":4,"hardware_sessions":{"mode":"explicit","value":3}}','only the changed choice is sent');
  assert.equal(cached,saved);
  assert.match(mount.innerHTML,/data-revision="5"/);
  assert.deepEqual(toasts,['Resource choices saved']);
  const settingsSource=fs.readFileSync(path.join(WEB,'pages/settings.js'),'utf8');
  assert.match(settingsSource,/if\(tab==="system"&&key==="settings"\)\{\s*paintResourceLimits\(value\);/);
});
