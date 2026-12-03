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
  const html=h.systemCapacityCard({transcode_capacity_revision:7,transcode_capacity_settings:{
    hardware_sessions:{state:'legacy_ambiguous',stored_value:0},software_pool_threads:{state:'absent',stored_value:null}
  }});
  assert.match(html,/Legacy value: confirm this limit or switch to Automatic/);
  assert.match(html,/Zero disables hardware sessions/);
  assert.match(html,/does not ban software playback/);
  assert.match(html,/no node-local default has been saved/);
  assert.doesNotMatch(html,/type="checkbox"|disabled|benchmark required/i);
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
  assert.doesNotMatch(html,/On this node|managed transcode|7 days|Plurx package|Verified Plurx/);
  assert.ok(html.indexOf('Encoding preference')<html.indexOf('Hardware decoding'));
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

test('Unmeasured storage says so and offers the measurement instead of claiming one is running',()=>{
  const h=harness(),sys=fixture('linux');
  sys.storage={ran:false,mounts:[],measured_at:null};
  const html=h.systemStorageCard(sys);
  assert.match(html,/Not measured since this server started/);
  assert.match(html,/>Not measured<\/span>/);
  assert.match(html,/remeasureStorage\(this\)/);
  assert.doesNotMatch(html,/measuring/);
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

test('Resource ownership keeps unknown task and memory peaks distinct from reserved minima',()=>{
  const h=harness();
  const html=h.systemResourceOwnershipCard({resource_ownership:{state:'available',unreconciled_custody:true,accounting:{held:2,unknown_held:1,used:{peak_memory_bytes:4096},managed_memory_peak_bytes:{state:'unknown',value:'unbounded'},managed_kernel_task_peak:{state:'unknown',value:'unbounded'},capacity:{kernel_tasks:{state:'known',value:20}},capacity_observation_age_ms:{state:'unknown',value:'first_sample'}}}});
  assert.match(html,/Known reserved memory/);
  assert.match(html,/Service history is unknown/);
  assert.match(html,/Unknown \(unbounded\)/);
  assert.match(html,/Other playback paths are outside/);
  assert.match(html,/Unreconciled custody remains held/);
  assert.doesNotMatch(html,/type="checkbox"|disabled|>0<|NaN/);
  assert.match(h.systemResourceOwnershipCard({resource_ownership:{state:'accounting_unavailable',unreconciled_custody:null,accounting:null}}),/Accounting is unknown/);
  const fenced=h.systemResourceOwnershipCard({resource_ownership:{state:'available',unreconciled_custody:true,accounting:{held:1,unknown_held:1,used:{peak_memory_bytes:4096},capacity:{},native_overage_fenced:true}}});
  assert.match(fenced,/owned operation exceeded its reserved resources/);
  assert.match(fenced,/custody and extra charge remain held/);
  assert.match(fenced,/counted direct reads/);
  assert.doesNotMatch(fenced,/type="checkbox"|NaN/);
  const planning=h.systemResourceOwnershipCard({resource_ownership:{state:'available',accounting:{held:1,unknown_held:0,used:{peak_memory_bytes:8192},capacity:{},planning_metadata_held:1,planning_metadata_reserved_bytes:{state:'known',value:8192}}}});
  assert.match(planning,/Planning metadata: 1 held roles/);
  assert.match(planning,/8192 reserved bytes \(included above\)/);
  assert.match(planning,/cleanup records stay charged/);
  const planningWork=h.systemResourceOwnershipCard({resource_ownership:{state:'available',planning:{metadata_owners:2,native_roles_held:1,original_tasks_pending:1,cleanup_requested:1,uncertain_native_owners:1}}});
  assert.match(planningWork,/2 retained metadata owners; 1 native roles held/);
  assert.match(planningWork,/1 original tasks pending; 1 cleanup requests; 1 uncertain native owners/);
  const unavailable=h.systemResourceOwnershipCard({resource_ownership:{state:'available',planning:null}});
  assert.match(unavailable,/Planning owner details are unavailable/);
  assert.doesNotMatch(unavailable,/0 retained metadata owners/);
  assert.equal(h.systemResourceOwnershipCard({}), '');
});


test('Copy cleanup reports actual held charge and preserves unavailable inventory',()=>{
  const h=harness();
  const card=copy_cleanup=>h.systemResourceOwnershipCard({resource_ownership:{state:'available',copy_cleanup}});
  assert.doesNotMatch(card(undefined),/Copy cleanup|No copy cleanup holds/);
  assert.match(card(null),/Copy cleanup details are unavailable; no empty inventory is implied/);
  assert.doesNotMatch(card(null),/No copy cleanup holds|Reserved CPU/);
  assert.match(card([]),/No copy cleanup holds were observed/);
  const html=card([{preparation_id:'prep<unsafe>',graph_id:'graph"unsafe',reason:'Process launch <unknown>',held_resources:{
    cpu_ns_per_second:750000001,peak_memory_bytes:4097,handles:7,processes:1,hardware_slots:0,tuner_slots:2,scratch_bytes:8193
  }}]);
  assert.match(html,/prep&lt;unsafe&gt;/);
  assert.match(html,/graph&quot;unsafe/);
  assert.match(html,/Process launch &lt;unknown&gt;/);
  for(const [label,value] of [['CPU (ns per second)',750000001],['memory (bytes)',4097],['handles',7],['processes',1],['hardware slots',0],['tuner slots',2],['storage (bytes)',8193]]){
    assert.ok(html.includes(`Reserved ${label}</dt><dd>${value}</dd>`),label);
  }
  assert.match(html,/held for reconciliation/);
  assert.match(html,/A restart alone does not release this charge/);
  assert.doesNotMatch(html,/<button|type="checkbox"|onclick|<unsafe>|measured RSS<\/dd>/);
  const retry=card([{preparation_id:'same',reason:'Child termination is pending another cleanup attempt',held_resources:{handles:3}}]);
  assert.match(retry,/pending another cleanup attempt/);
  assert.match(retry,/graph identity unavailable/);
  assert.match(retry,/Reserved CPU \(ns per second\)<\/dt><dd>Unknown/);
  assert.match(retry,/Reserved handles<\/dt><dd>3/);
  assert.doesNotMatch(retry,/NaN|undefined/);
  const invalid=card([{preparation_id:'invalid',held_resources:{cpu_ns_per_second:Number.MAX_SAFE_INTEGER+1,peak_memory_bytes:-1}}]);
  assert.match(invalid,/Reserved CPU \(ns per second\)<\/dt><dd>Unknown/);
  assert.match(invalid,/Reserved memory \(bytes\)<\/dt><dd>Unknown/);
  assert.match(card([{preparation_id:'missing'}]),/Reserved handles<\/dt><dd>Unknown/);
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
// A page with a live render generation, a card in the document and an api().
function admissionPage(api,current=()=>true){
  const painted=[];
  const card={querySelectorAll:()=>[],set outerHTML(html){painted.push(html);}};
  const calls=[];
  const page=harness({PAGE_RENDER_GENERATION:5,settingsCurrent:current,queueMicrotask:fn=>fn(),
    document:{getElementById:id=>id==='system-admission-card'?card:null},
    api:async path=>{calls.push(path);return api(path);}});
  return {page,painted,calls};
}
const settle=()=>new Promise(resolve=>setImmediate(resolve));
test('Admission capacity shows six measured ceilings with sources and admits',()=>{
  const h=harness(),html=h.systemAdmissionCapacityCard(admissionSys());
  assert.equal((html.match(/data-admission-dimension=/g)||[]).length,6);
  for(const text of ['8 cores','31.3 GiB','1,048,000','NOFILE limit minus files already open','4,096','61,440','212 GiB','8 threads','MemTotal','free space on the scratch volume'])assert.ok(html.includes(text),text);
  assert.match(html,/class="pill ok">Admitting</);
  assert.match(html,/All six dimensions measured/);
  assert.doesNotMatch(html,/role="status"|>Unknown<|NaN|undefined/);
  assert.doesNotMatch(html,/hardware|tuner/i);
});
test('Admission capacity names an unknown dimension in red and lists only the paths it blocks',()=>{
  const h=harness(),html=h.systemAdmissionCapacityCard(admissionSys({memory_bytes:unknown('inaccessible')}));
  assert.match(html,/class="pill bad">Cannot admit: memory unknown</);
  assert.match(html,/data-admission-dimension="memory"><td[^>]*>Memory<\/td><td[^>]*color:var\(--bad\)[^>]*>Unknown<\/td><td[^>]*>could not be read \(inaccessible\)/);
  assert.match(html,/<div role="status"[^>]*><b>Memory is unknown, so this node refuses:<\/b>/);
  assert.ok(html.includes(ALL_PATHS));
  const cpu=h.systemAdmissionCapacityCard(admissionSys({cpu_ns_per_second:unknown('stale')}));
  assert.match(cpu,/Cannot admit: CPU unknown/);
  assert.match(cpu,/CPU is unknown, so this node refuses:<\/b><span>software VOD · adaptive streams · work from other nodes · native packaging<\/span>/,'direct play reserves no CPU');
  const scratch=h.systemAdmissionCapacityCard(admissionSys({scratch_bytes:unknown('inaccessible')}));
  assert.match(scratch,/refuses:<\/b><span>work needing scratch space<\/span>/);
  assert.doesNotMatch(scratch,/direct play/);
  const two=h.systemAdmissionCapacityCard(admissionSys({handles:unknown('unbounded'),scratch_bytes:unknown('inaccessible')}));
  assert.match(two,/Cannot admit: file handles, scratch storage unknown/);
  assert.match(two,/File handles and scratch storage are unknown, so this node refuses:<\/b><span>direct play · [^<]*native packaging · work needing scratch space<\/span>/);
  assert.match(h.systemAdmissionCapacityCard(admissionSys({handles:unknown('incomplete_tree')})),/cgroup view changed while sampling \(incomplete tree\)/);
});
test('Admission capacity never says Admitting while the ledger cannot admit',()=>{
  const h=harness();
  const full=h.systemAdmissionCapacityCard(admissionSys({scratch_bytes:known(0)}));
  assert.match(full,/class="pill bad">Cannot admit: scratch storage exhausted</);
  assert.match(full,/data-admission-dimension="scratch"><td[^>]*>Scratch storage<\/td><td[^>]*color:var\(--bad\)[^>]*>None free</);
  assert.doesNotMatch(full,/All six dimensions measured|role="status"/);
  const sys=admissionSys();
  sys.resource_ownership.accounting.native_overage_fenced=true;
  const fenced=h.systemAdmissionCapacityCard(sys);
  assert.match(fenced,/Cannot admit: paused after a native overage/);
  assert.doesNotMatch(fenced,/Admitting|All six dimensions measured/);
});
test('An old admission sample is not shown as a green verdict',()=>{
  const h=harness(),sys=admissionSys();
  sys.resource_ownership.accounting.capacity_observation_age_ms=known(600000);
  const html=h.systemAdmissionCapacityCard(sys);
  assert.match(html,/<span class="pill">Admitting at last sample<\/span>/);
  assert.match(html,/Sampled 10 min ago; the node reads these again before each admission/);
  assert.doesNotMatch(html,/pill ok|All six dimensions measured/);
  assert.match(h.systemAdmissionCapacityCard(admissionSys()),/Sampled 0 s ago\.<\/p>/);
});
test('Admission capacity is one muted line on macOS and claims nothing without a ledger',()=>{
  const h=harness();
  const mac=h.systemAdmissionCapacityCard(admissionSys({},{platform:'macos',resource_ownership:{state:'not_installed',accounting:null}}));
  assert.match(mac,/<p class="muted">Not measured on macOS: the resource ledger is Linux-only by design\.<\/p>/);
  assert.doesNotMatch(mac,/<table|role="status"|pill/);
  const missing=h.systemAdmissionCapacityCard({platform:'linux',resource_ownership:{state:'accounting_unavailable',accounting:null}});
  assert.match(missing,/Admission capacity is unavailable \(accounting unavailable\); no ceiling is implied/);
  assert.doesNotMatch(missing,/Admitting|Cannot admit/);
  assert.equal(h.systemAdmissionCapacityCard({platform:'linux'}),'');
});
test('Admission capacity sits above Resource ownership in the System panel',()=>{
  const h=harness(),html=h.systemPanel({...fixture('linux'),...admissionSys()});
  assert.ok(html.indexOf('Admission capacity')>0);
  assert.ok(html.indexOf('Admission capacity')<html.indexOf('Resource ownership'));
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
    const {page,painted,calls}=admissionPage(()=>report);
    const first=page.systemAdmissionCapacityCard(admissionSys());
    assert.match(first,/pill ok">Admitting/,'before the cluster answers');
    await settle();
    assert.deepEqual(calls,['/cluster/features']);
    const html=painted.at(-1);
    assert.match(html,/class="pill bad">Cannot admit: memory unknown</);
    assert.match(html,/Memory is unknown, so this node refuses:/);
    assert.match(html,/The cluster&#39;s last read of this node found memory unknown/);
    assert.match(html,/id="system-admission-refusals">Seen since [^<]+· 43 refusals/);
    assert.doesNotMatch(html,/pill ok|All six dimensions measured/);
    assert.match(page.systemAdmissionCapacityCard(admissionSys()),/Cannot admit: memory unknown/,'a repaint in the same generation keeps the cluster view');
    assert.deepEqual(calls,['/cluster/features'],'one read per render generation');
  }
  const {page,painted}=admissionPage(()=>({nodes:[{node_id:'node-a',admission:{can_admit:false,unknown_dimensions:[]}}],features:[]}));
  page.systemAdmissionCapacityCard(admissionSys());
  await settle();
  assert.match(painted.at(-1),/Cannot admit: reported by the cluster/);
  assert.match(painted.at(-1),/The cluster reports that this node cannot admit\./);
});
test('An absent endpoint or a page that moved on leaves the local card alone',async()=>{
  const absent=admissionPage(()=>{const error=new Error('Not Found');error.status=404;throw error;});
  const html=absent.page.systemAdmissionCapacityCard(admissionSys({memory_bytes:unknown('inaccessible')}));
  await settle();
  assert.deepEqual(absent.painted,[]);
  assert.doesNotMatch(html,/system-admission-refusals|Seen since/,'no counts without the endpoint');
  const moved=admissionPage(()=>summaryReport,()=>false);
  moved.page.systemAdmissionCapacityCard(admissionSys());
  await settle();
  assert.deepEqual(moved.painted,[]);
});
