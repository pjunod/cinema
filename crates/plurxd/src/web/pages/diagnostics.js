"use strict";

let DIAGNOSTIC_ENROLLMENT_CONTROLLER=null, DIAGNOSTIC_INSTALLATION=null;
let DIAGNOSTIC_VERIFIED_TOKEN=null;
let DIAGNOSTIC_REPORT=null, DIAGNOSTIC_AUTH_SERIAL=0, DIAGNOSTIC_AUTH_READY=Promise.resolve();
async function diagnosticBindAccount() {
  const serial=++DIAGNOSTIC_AUTH_SERIAL,token=TOKEN;
  const identity=token&&token===DIAGNOSTIC_VERIFIED_TOKEN&&ME&&SERVER?.instance_id?location.origin+'\n'+SERVER.instance_id+'\n'+String(ME.id):null;
  const bytes=new TextEncoder().encode(identity||'anonymous');
  const scope=identity?Array.from(new Uint8Array(await cinemaDiagnosticSHA256(bytes)),v=>v.toString(16).padStart(2,'0')).join(''):'anonymous';
  if(serial!==DIAGNOSTIC_AUTH_SERIAL||token!==TOKEN)return;
  if(DIAGNOSTIC_REPORT && DIAGNOSTIC_REPORT.token!==token) closeDiagnostics(true);
  await CinemaDiagnostics.bind(scope);
}
function diagnosticAuthChanged(){DIAGNOSTIC_ENROLLMENT_CONTROLLER?.abort();DIAGNOSTIC_ENROLLMENT_CONTROLLER=null;DIAGNOSTIC_AUTH_READY=diagnosticBindAccount().catch(()=>{});}
function diagnosticInstallation(){if(DIAGNOSTIC_INSTALLATION)return DIAGNOSTIC_INSTALLATION;try{const saved=localStorage.getItem('cinema_diagnostic_installation');if(CinemaDiagnosticWire.uuid(saved))return DIAGNOSTIC_INSTALLATION=saved;}catch(_){}DIAGNOSTIC_INSTALLATION=CinemaDiagnostics.uuid();try{localStorage.setItem('cinema_diagnostic_installation',DIAGNOSTIC_INSTALLATION);}catch(_){}return DIAGNOSTIC_INSTALLATION;}
async function diagnosticProvisionForCurrentAccount(){
  if(!TOKEN||!ME)return;const token=TOKEN,generation=AUTH_GENERATION;DIAGNOSTIC_VERIFIED_TOKEN=token;diagnosticAuthChanged();await DIAGNOSTIC_AUTH_READY;if(token!==TOKEN||generation!==AUTH_GENERATION)return;

}
function diagnosticRevokeEnrollment(token){
  if(!token)return Promise.resolve();const controller=new AbortController(),timer=setTimeout(()=>controller.abort(),2000);
  return fetch('/api/v1/diagnostics/enrollments',{method:'DELETE',headers:{Authorization:'Bearer '+token,'Content-Type':'application/json'},body:JSON.stringify({installation_id:diagnosticInstallation()}),credentials:'omit',redirect:'error',signal:controller.signal}).catch(()=>{}).finally(()=>clearTimeout(timer));
}
function diagnosticCurrent(run){return DIAGNOSTIC_REPORT===run&&!run.controller.signal.aborted&&run.generation===AUTH_GENERATION&&run.token===TOKEN;}
function diagnosticMessage(run,message){if(diagnosticCurrent(run))run.root.querySelector('[data-diagnostic-status]').textContent=message;}
function diagnosticElement(run,name){return run.root.querySelector('[data-diagnostic="'+name+'"]');}
function diagnosticPlayback() {
  let p;try{p=PLAYER;}catch(_){return{};}const video=/** @type {HTMLVideoElement} */(document.getElementById('video'));if(!p||!video||!TOKEN||!ME||!CinemaDiagnostics.owns(p.mediaAttachment,AUTH_GENERATION))return{};
  const facts=CinemaDiagnostics.facts({correlation:CinemaDiagnostics.correlation(p.mediaAttachment,AUTH_GENERATION),mode:p.method||'unknown',playhead_ms:Math.max(0,Math.round((video.currentTime||0)*1000)),width:video.videoWidth||0,height:video.videoHeight||0,state:video.paused?'paused':video.readyState>=3?'playing':'waiting'});
  const source=p.source||{};const codec=value=>['h264','hevc','av1','vp9','aac','ac3','eac3','dts','truehd','opus','flac','pcm'].includes(value)?value:'unknown';
  facts.source_codec=codec(source.video_codec);facts.delivered_codec='unknown';facts.render_range='unknown';
  return{facts,title:typeof p.title==='string'?Array.from(p.title).slice(0,256).join('').replace(/[\x00-\x1f\x7f-\x9f]/g,''):null};
}
async function showDiagnostics(newIncident=false) {
  if(DIAGNOSTIC_REPORT)return;
  if(typeof closeMenus==='function')closeMenus();
  const authGeneration=AUTH_GENERATION,token=TOKEN;
  await DIAGNOSTIC_AUTH_READY;
  if(authGeneration!==AUTH_GENERATION||token!==TOKEN||DIAGNOSTIC_REPORT)return;
  if(newIncident===true)await CinemaDiagnostics.forgetReproduction();
  const root=document.createElement('div');root.id='diagnostic-dialog';root.className='connectdialog diagnostic-dialog';root.setAttribute('role','dialog');root.setAttribute('aria-modal','true');root.setAttribute('aria-labelledby','diagnostic-heading');
  const active=CinemaDiagnostics.current();const recovered=await CinemaDiagnosticStore.get('reproduction:'+active.scope);if(authGeneration!==AUTH_GENERATION||token!==TOKEN||active.epoch!==CinemaDiagnostics.current().epoch||active.scope!==CinemaDiagnostics.current().scope||DIAGNOSTIC_REPORT)return;const capture=active.reproduction?.capture||active.completed||(recovered?.expires>Date.now()&&recovered.capture?.scope===active.scope?{...recovered.capture,epoch:active.epoch}:CinemaDiagnostics.freeze()),playback=diagnosticPlayback();
  if(Object.keys(playback.facts||{}).length){const row=structuredClone(capture.events[capture.events.length-1]||{run_id:CinemaDiagnostics.uuid(),sequence:'0',utc:capture.captured_at,elapsed_ms:0,domain:'playback',kind:'sample',facts:{}});row.run_id=CinemaDiagnostics.uuid();row.sequence='0';row.domain='playback';row.kind='sample';row.facts=playback.facts;capture.events.push(row);}
  const run={root,capture,playback,generation:authGeneration,token,controller:new AbortController(),opener:document.activeElement,previousOverflow:document.body.style.overflow,busy:false,server:null,connection:[],delivery:null,deliveryState:null,pollTimer:null,qrUrl:null,reproduction:null};DIAGNOSTIC_REPORT=run;
  root.innerHTML=`<div class="card diagnostic-card"><button type="button" class="connectx" data-diagnostic="close" aria-label="Close report">✕</button><h2 id="diagnostic-heading">Report a problem</h2><button type="button" data-diagnostic="new">Capture a new incident</button>
    <p>Your recent diagnostic window was frozen before this form opened. Automatic evidence excludes credentials, addresses, request bodies and raw error text. Titles are optional; your description is included explicitly. Browser crash stacks and DNS/TLS details are unavailable.</p>
    <p data-diagnostic-status role="status" aria-live="polite">Local capture ready. Server evidence is being collected if signed in.</p>
    <label>Category <select data-diagnostic="category"><option value="playback">Playback</option><option value="connection">Connection</option><option value="connection">Sign-in</option><option value="interface">Interface</option><option value="interface">Crash or restart</option><option value="other">Other</option></select></label>
    <label>Description <textarea data-diagnostic="description" maxlength="4000" rows="4" placeholder="What happened, and what did you expect?"></textarea></label>
    <label class="row"><input type="checkbox" data-diagnostic="titles" style="width:auto"> Include the selected title</label>
    <p class="hint" data-diagnostic="coverage"></p><div class="row diagnostic-actions"><button type="button" data-diagnostic="export">Save diagnostic ZIP</button></div>
    <p>Attach the ZIP to your bug or issue report. Saving does not submit it.</p>
    <details data-diagnostic="incident" hidden><summary>Find earlier playback on this server</summary>
      <p>Administrator access · Times in UTC. Choose up to 30 minutes. Search includes two minutes of nearby events on either side for each matching session.</p>
      <label>Start (UTC)<input data-diagnostic="since" type="datetime-local" step="1"></label>
      <label>End (UTC)<input data-diagnostic="until" type="datetime-local" step="1"></label>
      <button type="button" data-diagnostic="search">Find playback sessions</button>
      <p role="status" data-diagnostic="result"></p>
      <div data-diagnostic="matches"></div>
      <button type="button" data-diagnostic="historical" hidden>Save incident ZIP</button>
      <p>Only the incident ZIP includes this selection. Server history stays out of drafts and delivery links.</p>
    </details>
    <details><summary>Reproduce and check connection</summary><p>Reproduction records at most five minutes. Checks observe your current connection for at most fifteen seconds; they do not repair playback.</p><div class="row"><button type="button" data-diagnostic="reproduce">Start reproduction</button><button type="button" data-diagnostic="stop" hidden>Stop and review</button><button type="button" data-diagnostic="check">Run connection checks</button><button type="button" data-diagnostic="system">Collect administrator system snapshot</button></div></details>
    <details><summary>Local diagnostic privacy</summary><label class="row"><input type="checkbox" data-diagnostic="history" style="width:auto"> Keep bounded recent diagnostic history</label><button type="button" data-diagnostic="clear">Clear local diagnostics</button><p>Disabling history leaves this already frozen report available; Clear removes it. Local drafts expire after 24 hours. Clearing removes local evidence and cached delivery authority; it does not undo a submitted support report.</p></details>
  </div>`;
  document.body.append(root);document.body.style.overflow='hidden';
  diagnosticElement(run,'titles').disabled=!playback.title;diagnosticElement(run,'history').checked=CinemaDiagnostics.current().enabled;
  diagnosticIncident(run);
  diagnosticElement(run,'system').hidden=!ME?.is_admin;diagnosticElement(run,'system').addEventListener('click',()=>diagnosticAction(run,r=>diagnosticSnapshot(r,true)));
  diagnosticElement(run,'new').disabled=!!CinemaDiagnostics.current().reproduction;diagnosticElement(run,'new').addEventListener('click',()=>{closeDiagnostics();if(!DIAGNOSTIC_REPORT)void showDiagnostics(true);});
  diagnosticElement(run,'close').addEventListener('click',()=>closeDiagnostics());
  for(const [name,fn]of [['export',diagnosticExport],['check',diagnosticCheck]])diagnosticElement(run,name).addEventListener('click',()=>diagnosticAction(run,fn));
  diagnosticElement(run,'reproduce').addEventListener('click',()=>diagnosticReproduce(run));diagnosticElement(run,'stop').addEventListener('click',()=>diagnosticFinishReproduction(run,CinemaDiagnostics.stopReproduction()));
  diagnosticElement(run,'history').addEventListener('change',()=>CinemaDiagnostics.disable(!diagnosticElement(run,'history').checked));
  diagnosticElement(run,'clear').addEventListener('click',()=>{CinemaDiagnostics.clear();closeDiagnostics(true);});
  // diagnostic-modal-keyboard-adapter:begin
  root.addEventListener('keydown',event=>{if(event.key==='Tab'){const controls=Array.from(/** @type {NodeListOf<HTMLElement & {disabled?:boolean}>} */(root.querySelectorAll('button,input,textarea,select,summary'))).filter(el=>!el.disabled&&!el.closest('[hidden]')&&el.getClientRects().length);const first=controls[0],last=controls[controls.length-1];if(event.shiftKey&&document.activeElement===first){event.preventDefault();last.focus();}else if(!event.shiftKey&&document.activeElement===last){event.preventDefault();first.focus();}}});
  // diagnostic-modal-keyboard-adapter:end
  if(CinemaDiagnostics.current().reproduction){run.reproduction=CinemaDiagnostics.current().reproduction.id;diagnosticElement(run,'reproduce').hidden=true;diagnosticElement(run,'stop').hidden=false;}
  diagnosticElement(run,'close').focus();diagnosticCapabilities(run);diagnosticSnapshot(run);
  const previous=await CinemaDiagnosticStore.get('draft:'+capture.scope);if(diagnosticCurrent(run)&&previous&&previous.expires>Date.now()&&previous.capture&&previous.capture.scope===capture.scope){const button=document.createElement('button');button.type='button';button.textContent='Resume saved local draft';button.addEventListener('click',()=>{run.capture=previous.capture;diagnosticSnapshot(run);run.playback.title=previous.consentedTitle||null;run.deliveryState=previous.delivery||null;if(run.deliveryState){for(const name of ['description','category','titles'])diagnosticElement(run,name).disabled=true;}diagnosticElement(run,'description').value=previous.description||'';diagnosticElement(run,'category').value=previous.category||'other';diagnosticElement(run,'titles').checked=!!previous.titles;diagnosticMessage(run,'Saved local draft restored. Save its ZIP to attach it to an issue.');});root.querySelector('.diagnostic-actions').append(button);}
}
async function diagnosticAction(run,fn) {
  if(!diagnosticCurrent(run)||run.busy)return;run.busy=true;run.root.setAttribute('aria-busy','true');
  try{await fn(run);}catch(error){if(diagnosticCurrent(run))diagnosticMessage(run,'The operation could not finish. Your local capture remains available; retry explicitly.');}finally{run.busy=false;if(diagnosticCurrent(run))run.root.removeAttribute('aria-busy');}
}
async function diagnosticCapabilities(run) {try{const wall=Date.now(),began=performance.now();const value=await api('/diagnostics/capabilities',{signal:run.controller.signal});if(!diagnosticCurrent(run))return;const duration=Math.round(performance.now()-began),offset=Math.round(value.server_time_ms-(wall+duration/2));if(Number.isSafeInteger(offset)&&Math.abs(offset)<=604800000&&duration<=15000){run.clock={run_id:CinemaDiagnostics.uuid(),sequence:'0',utc:new Date().toISOString().slice(0,19)+'Z',elapsed_ms:0,domain:'coverage',kind:'availability',facts:{observed:true,clock_ahead_ms:Math.max(0,offset),clock_behind_ms:Math.max(0,-offset),clock_uncertainty_ms:duration+1}};}}catch(_){}diagnosticCoverage(run);}
function diagnosticCoverage(run) {if(!diagnosticCurrent(run))return;diagnosticElement(run,'coverage').textContent='Client: '+run.capture.events.length+' events; dropped '+run.capture.dropped+'. Persistence: '+run.capture.persistence+'. Server: '+(run.server?.state||'not available')+'. Render range: unknown. Browser platform crash evidence: unsupported.';}
function diagnosticSnapshot(run,includeSystem=false) {
  run.server=null;
  run.snapshot=diagnosticCollect(run,includeSystem);
  return run.snapshot;
}
async function diagnosticCollect(run,includeSystem) {
  if(!run.token)return;const serial=run.snapshotSerial=(run.snapshotSerial||0)+1;let snapshotId=null;
  try{
    const labels=new Set();
    for(let i=run.capture.events.length-1;i>=0&&labels.size<8;i--){
      const label=run.capture.events[i].facts?.correlation;
      if(typeof label==='string'&&/^s-[0-9a-f]{64}$/.test(label))labels.add(label);
    }
    const [correlation,...related]=labels;
    // The original report time stays frozen when reproduction appends events.
    const extension=run.capture.mode==='reproduction'?Math.min(300000,Math.max(0,run.capture.window_ms-600000)):0;
    const body={incident_at_ms:Date.parse(run.capture.captured_at)+extension,window_ms:Math.min(600000,run.capture.window_ms),include_system:includeSystem,...(correlation?{correlation}:{})};
    const create=fields=>api('/diagnostics/snapshots',{method:'POST',body:fields,signal:run.controller.signal});
    let job;
    try{job=await create({...body,include_terminal_cause:true,...(related.length?{related}:{})});}
    catch(error){
      if(error.status!==400||!diagnosticCurrent(run)||serial!==run.snapshotSerial)throw error;
      job=await create(body); // Older servers reject unknown request fields.
    }
    snapshotId=job.id;
    if(!diagnosticCurrent(run)||serial!==run.snapshotSerial)return;
    const deadline=performance.now()+6000;while(diagnosticCurrent(run)&&serial===run.snapshotSerial&&performance.now()<deadline){const result=await api('/diagnostics/snapshots/'+job.id,{signal:run.controller.signal});if(!diagnosticCurrent(run))return;if(result.state!=='pending'){if(result.version!==CinemaDiagnosticWire.version||!Array.isArray(result.events)||result.events.length>10000)throw new Error('Invalid projection');result.events=result.events.map(e=>CinemaDiagnosticWire.event(JSON.stringify(e)));if(serial===run.snapshotSerial)run.server=result;break;}await new Promise(resolve=>setTimeout(resolve,250));}
  }catch(_){if(diagnosticCurrent(run)&&serial===run.snapshotSerial)run.server={state:'unavailable',components:[{name:'server',state:'unavailable',reason:'connection_failed'}],events:[]};}finally{const id=snapshotId;if(/^[a-f0-9-]{36}$/.test(id||'')&&run.generation===AUTH_GENERATION){const cleanup=new AbortController();const timer=setTimeout(()=>cleanup.abort(),1000);try{await api('/diagnostics/snapshots/'+id,{method:'DELETE',signal:cleanup.signal});}catch(_){}finally{clearTimeout(timer);}}}diagnosticCoverage(run);
}
// Only this explicit local download can receive another account's evidence.
// Never attach results to a draft, a restored report or a hosted handoff.
function diagnosticIncident(run) {
  if (!run.token || !ME?.is_admin) return;
  const el = key => diagnosticElement(run,key);
  el('incident').hidden=false;
  const until=Date.now();
  el('since').value=new Date(until-900000).toISOString().slice(0,19);
  el('until').value=new Date(until).toISOString().slice(0,19);
  const save=el('historical'), list=el('matches'), status=el('result');
  const utc=key=>Date.parse(el(key).value+'Z');
  let selection=null;
  function reset(){
    selection=null;
    list.replaceChildren();
    save.hidden=true;
    status.textContent='';
  }
  for(const key of ['since','until'])el(key).addEventListener('input',reset);
  el('search').addEventListener('click',()=>diagnosticAction(run,async()=>{
    reset();
    if(!diagnosticCurrent(run)||!ME?.is_admin)return;
    const from=utc('since'),to=utc('until');
    if(!Number.isSafeInteger(from)||!Number.isSafeInteger(to)||from>=to||to-from>1800000||to>Date.now()+60000){
      status.textContent='Choose a past UTC interval of up to 30 minutes.';
      return;
    }
    const windowLabel=new Date(from).toISOString()+' to '+new Date(to).toISOString();
    status.textContent='Searching this server…';
    const choices=[];
    let coverage='unavailable';
    try{
      const result=await api('/diagnostics/history',{method:'POST',body:{from_ms:from,to_ms:to},signal:run.controller.signal});
      if(!diagnosticCurrent(run)||!ME?.is_admin||from!==utc('since')||to!==utc('until'))return;
      if(!['partial','empty','expired','disabled','overflow'].includes(result.coverage))throw new Error();
      let count=0;
      for(const [label,group] of Object.entries(result.sessions)){
        if(!/^s-[a-f0-9]{64}$/.test(label)||!['Apple TV','Apple','Android','Web','Unknown'].includes(group.device)
          ||!Array.isArray(group.events)||!group.events.length||(count+=group.events.length)>600)throw new Error();
        const events=group.events.map(row=>CinemaDiagnosticWire.event(JSON.stringify(row)));
        if(events.some(e=>e.facts.correlation!==label||Date.parse(e.utc)<from-121000||Date.parse(e.utc)>=to+120000))throw new Error();
        const input=document.createElement('input');
        input.type='checkbox';input.style.width='auto';
        const row=document.createElement('label');row.className='row';
        const outcomes=events.flatMap(e=>[e.facts.status,e.facts.terminal_cause].filter(Boolean));
        const line=group.device+' · '+events[0].utc.slice(11,19)+' UTC · '+label.slice(0,12)+' · '+events.length+' events'+(outcomes.length?' · '+outcomes.slice(0,6).join(' → '):'');
        row.append(input,document.createTextNode(line));
        choices.push({row,input,line,events});
      }
      coverage=result.coverage;
    }catch(_){
      choices.length=0;
    }
    if(!diagnosticCurrent(run)||!ME?.is_admin||from!==utc('since')||to!==utc('until'))return;
    const explanation={
      partial:'Partial history. Evidence comes from this server and may have gaps.',
      empty:'No matching playback in this interval on this server.',
      expired:'History expired. Search covers up to seven days within server retention.',
      disabled:'Server telemetry is disabled.',
      unavailable:'Server history unavailable. Check the connection or server version.',
      overflow:'Partial history. Search limit reached. Try a shorter interval.'
    }[coverage];
    const detail=(choices.length+' matching sessions. ')+explanation;
    status.textContent=detail+(choices.length?' Select the affected sessions.':' Save the ZIP to record this gap.');
    list.replaceChildren(...choices.map(x=>x.row));
    selection={from,to,choices,coverage,context:'Server playback history (UTC) '+windowLabel+'\n'+detail};
    save.hidden=false;
  }));
  save.addEventListener('click',()=>diagnosticAction(run,async()=>{
    if(!diagnosticCurrent(run)||!ME?.is_admin||!selection||selection.from!==utc('since')||selection.to!==utc('until'))return;
    const selected=selection.choices.filter(c=>c.input.checked);
    if(selection.choices.length&&!selected.length){status.textContent='Select at least one affected session before saving.';return;}
    const events=selected.flatMap(s=>s.events).sort((a,b)=>a.utc.localeCompare(b.utc)||Number(a.sequence)-Number(b.sequence));
    const context=[selection.context,selected.length+' selected sessions. Browser events describe the reporting device.',
      ...selected.slice(0,8).map(s=>s.line),...(selected.length>8?['Additional sessions are listed in the server event file.']:[])].join('\n');
    const note=diagnosticElement(run,'description').value;
    const excess=Array.from(context+'\n\n'+note).length-4000;
    if(excess>0){
      status.textContent='Shorten the description by '+excess+' characters to include the incident details.';
      diagnosticElement(run,'description').focus();
      return;
    }
    const result=await diagnosticBundle(run,{events,context,coverage:selection.coverage});
    if(diagnosticCurrent(run)&&ME?.is_admin){
      CinemaDiagnosticExport.save(result.blob,result.manifest.report_id);
      diagnosticMessage(run,'Incident ZIP saved with '+events.length+' historical server events.');
    }
  }));
}
async function diagnosticBundle(run,incident=null) {
  // An immediate save should include the in-flight snapshot. Keep local
  // export bounded even if a request never returns.
  let timer;
  try{if(!incident)await Promise.race([run.snapshot,new Promise(resolve=>{timer=setTimeout(resolve,6500);})]);}
  finally{clearTimeout(timer);}
  if(!diagnosticCurrent(run))throw new Error('Report operation ended');
  const category=diagnosticElement(run,'category').value,description=diagnosticElement(run,'description').value;
  const title=diagnosticElement(run,'titles').checked&&run.playback.title;const components=[{name:'client',state:'complete'},{name:'platform',state:'unavailable',reason:'unsupported'},run.clock?{name:'clock',state:'complete'}:{name:'clock',state:'unavailable',reason:'clock_unknown'}];
  if(!run.capture.history_enabled&&run.capture.mode!=='reproduction')components[0]={name:'client',state:'partial',reason:'history_disabled'};else if(run.capture.dropped!=='0')components[0]={name:'client',state:'partial',reason:'overflow'};
  const events=run.capture.events.filter(e=>e.run_id&&e.facts).map(e=>({...e,facts:CinemaDiagnostics.facts(e.facts)}));
  if(run.clock)events.push(run.clock);
  const files={'description.txt':description,'client-events.jsonl':events.map(e=>JSON.stringify(e)).join('\n')+(events.length?'\n':'')};
  if(title)files['playback.json']=JSON.stringify({events:events.filter(e=>e.domain==='playback'),title});
  if(incident){
    if(!run.token||!ME?.is_admin)throw new Error('Administrator required');
    const reason=incident.coverage==='overflow'?'overflow':incident.coverage==='disabled'?'telemetry_disabled':incident.coverage==='unavailable'?'connection_failed':'context_unavailable';
    components.push({name:'server',state:incident.events.length?'partial':'unavailable',reason});
    if(incident.events.length)files['server-events.jsonl']=incident.events.map(e=>JSON.stringify(e)).join('\n')+'\n';
    files['description.txt']=incident.context+'\n\n'+description;
  } else {
    if(!run.server?.events?.length && run.server?.state==='unavailable')components.push({name:'server',state:'unavailable',reason:run.server.components?.find(c=>c.name==='server')?.reason||'context_unavailable'});
    if(run.server?.events?.some(e=>e.facts.active_producers!==undefined))files['server-snapshot.json']=JSON.stringify(run.server.events.filter(e=>e.facts.active_producers!==undefined));
    if(run.server?.events?.length){files['server-events.jsonl']=run.server.events.map(e=>JSON.stringify({...e,facts:CinemaDiagnostics.facts(e.facts)})).join('\n')+(run.server.events.length?'\n':'');for(const c of run.server.components||[])if(['server','workers'].includes(c.name)&&!components.some(v=>v.name===c.name))components.push(c);}
  }
  if(!components.some(c=>c.name==='server'))components.push({name:'server',state:'unavailable',reason:run.token&&!run.server?'connection_failed':'context_unavailable'});
  if(run.connection.length){files['connection.json']=JSON.stringify(run.connection);components.push({name:'connection',state:'complete'});}else components.push({name:'connection',state:'unavailable',reason:'not_requested'});
  const label=value=>typeof value==='string'&&/^[A-Za-z0-9._+-]{1,64}$/.test(value)?value:'unknown';
  const manifest={version:CinemaDiagnosticWire.version,report_id:incident?CinemaDiagnostics.uuid():run.capture.id,captured_at:run.capture.captured_at,category,scope:run.token?(ME?.is_admin?'administrator':'viewer'):'anonymous',client:{platform:layoutId()==='theater'?'browser_tv':'web',app_version:label(SERVER?.version),build:label(SERVER?.build),os_version:label(browserLabel()),device_model:'browser'},capture:{mode:run.capture.mode||'ordinary',window_ms:run.capture.window_ms,dropped_events:run.capture.dropped,persistence:run.capture.persistence},components,privacy:{titles_included:!!title,attachments_included:false},files:[]};
  const value=await CinemaDiagnosticExport.archive(manifest,files,run.controller.signal);if(!diagnosticCurrent(run))throw new Error('Report operation ended');return value;
}
async function diagnosticPersist(run) {
  if(!diagnosticCurrent(run))return;const record={key:'draft:'+run.capture.scope,type:'capture',at:Date.now(),expires:Date.now()+86400000,bytes:JSON.stringify(run.capture).length+(run.deliveryState?.archive?.size||0),capture:run.capture,description:diagnosticElement(run,'description').value,category:diagnosticElement(run,'category').value,titles:diagnosticElement(run,'titles').checked,consentedTitle:diagnosticElement(run,'titles').checked?run.playback.title:null,delivery:run.deliveryState};await CinemaDiagnosticStore.put(record);
}
async function diagnosticExport(run) {const blob=run.deliveryState?.archive||(await diagnosticBundle(run)).blob;await diagnosticPersist(run);if(!diagnosticCurrent(run))return;CinemaDiagnosticExport.save(blob,run.capture.id);diagnosticMessage(run,'Diagnostic ZIP saved. Attach it to your bug or issue report.');}
// Deferred hosted-delivery code retains historical privacy witnesses.
// The archive-only dialog does not register any of these actions.
async function diagnosticPrepareDelivery(run,destination) {
  run.frozenOrigin=run.deliveryState?.origin||destination;diagnosticElement(run,'origin').value=run.frozenOrigin;diagnosticElement(run,'origin').disabled=true;
  if(run.deliveryState?.state==='deleted'){run.capture.id=CinemaDiagnostics.uuid();run.deliveryState=null;}
  if(!run.deliveryState){const value=await diagnosticBundle(run),digest=await CinemaDiagnosticExport.digest(value.blob,run.controller.signal);run.deliveryState={origin:run.frozenOrigin,consented:true,archive:value.blob,binding:{report_id:run.capture.id,sha256:digest,length:value.blob.size,privacy:value.manifest.privacy},state:'local',enrollment:run.enrollment||null};await diagnosticPersist(run);}
  run.delivery=createCinemaDiagnosticDelivery({state:run.deliveryState,persist:()=>diagnosticPersist(run),current:()=>diagnosticCurrent(run),signal:run.controller.signal});
  for(const name of ['category','titles'])diagnosticElement(run,name).disabled=true;
}
async function diagnosticSend(run,phone) {
  if(CinemaDiagnostics.current().reproduction)throw new Error('Stop reproduction before delivery');
  const destination=run.deliveryState?.origin||run.frozenOrigin||diagnosticElement(run,'origin').value;if(!destination){diagnosticMessage(run,'This Cinema has no support destination. Save the report or enter an operator-issued invitation and its HTTPS origin.');return;}
  if(!confirm((phone?'Temporarily upload this selected report so an approved phone can finish it at ':'Send this selected report to ')+destination+'?'))return;
  await diagnosticPrepareDelivery(run,destination);diagnosticMessage(run,'Uploading the consented report. Local capture is retained.');
  const result=phone?await run.delivery.offer():await run.delivery.submit(diagnosticElement(run,'description').value);
  if(!diagnosticCurrent(run))return;if(result.state==='submitted'){await CinemaDiagnostics.forgetReproduction(run.capture.id);diagnosticMessage(run,'Report sent. Support reference: '+result.reference);return;}
  run.handoffDeadline=performance.now()+Math.min(1800000,result.expires_in_ms);diagnosticElement(run,'handoff').hidden=false;diagnosticElement(run,'code').textContent='Manual code: '+result.manual_code+' · expires in ten minutes. Open '+run.deliveryState.origin+' on the phone.';
  try{const qr=await run.delivery.request('handoffs/'+result.id+'/qr',null,run.deliveryState.management_grant);if(diagnosticCurrent(run)){if(run.qrUrl)URL.revokeObjectURL(run.qrUrl);run.qrUrl=URL.createObjectURL(new Blob([qr.svg],{type:'image/svg+xml'}));diagnosticElement(run,'qr').src=run.qrUrl;diagnosticElement(run,'qr').hidden=false;}}catch(_){}
  diagnosticPollPhone(run);
}
async function diagnosticPollPhone(run) {
  if(!diagnosticCurrent(run)||!run.deliveryState?.handoff)return;
  if(performance.now()>=run.handoffDeadline){diagnosticElement(run,'approve').hidden=true;diagnosticMessage(run,'Handoff monitoring expired. Your local capture remains available.');return;}
  try{const result=await run.delivery.handoffStatus();if(!diagnosticCurrent(run))return;
    if(result.state==='claim_pending'){run.comparison=result.comparison;diagnosticElement(run,'comparison').textContent='Compare with your phone: '+result.comparison;diagnosticElement(run,'approve').hidden=false;}
    else if(result.state==='approved'){if(!run.approvedSeen){run.approvedSeen=true;run.handoffDeadline=performance.now()+1800000;}diagnosticElement(run,'approve').hidden=true;diagnosticMessage(run,'Phone approved. Waiting for its explicit submission.');}
    else if(result.state==='submitted'){const receipt=await run.delivery.request('reports/'+run.capture.id+'/receipt',null,run.deliveryState.management_grant,'GET');await CinemaDiagnostics.forgetReproduction(run.capture.id);run.deliveryState.state='submitted';run.deliveryState.reference=receipt.reference;await diagnosticPersist(run);diagnosticMessage(run,'Report sent. Support reference: '+receipt.reference);return;}
    else if(['expired','revoked'].includes(result.state)){diagnosticElement(run,'approve').hidden=true;diagnosticMessage(run,'Handoff expired or canceled. Your local capture remains available.');return;}
  }catch(_){diagnosticMessage(run,'Support connection interrupted. The handoff remains subject to its expiry.');}
  run.pollTimer=setTimeout(()=>diagnosticPollPhone(run),2000);
}
async function diagnosticRedeem(run) {
  const selected=diagnosticElement(run,'origin').value;if(!confirm('Use an upload-only invitation at '+selected+'? No Cinema credential will be sent.'))return;
  const state={origin:selected};const delivery=createCinemaDiagnosticDelivery({state,persist:async()=>{},current:()=>diagnosticCurrent(run),signal:run.controller.signal});
  const proof=Array.from(crypto.getRandomValues(new Uint8Array(32)),v=>v.toString(16).padStart(2,'0')).join('');const value=await delivery.request('invitations/redeem',{code:diagnosticElement(run,'invitation').value.trim().toUpperCase(),proof});run.enrollment=value.invitation;diagnosticElement(run,'invitation').value='';diagnosticMessage(run,'Invitation ready for one explicitly consented report.');
}
function diagnosticReproduce(run) {
  if(!diagnosticCurrent(run)||run.deliveryState)return;run.reproduction=CinemaDiagnostics.startReproduction(capture=>diagnosticFinishReproduction(run,capture),run.capture);diagnosticElement(run,'reproduce').hidden=true;diagnosticElement(run,'stop').hidden=false;diagnosticMessage(run,'Reproduction is recording for at most five minutes. Dismiss this form, reproduce the issue, then reopen Report a problem to stop and review.');
}
function diagnosticFinishReproduction(run,capture) {if(!capture||!diagnosticCurrent(run))return;run.capture=capture;run.reproduction=null;diagnosticElement(run,'stop').hidden=true;diagnosticElement(run,'reproduce').hidden=false;diagnosticMessage(run,'Reproduction stopped. The original incident and report identity were retained. Review and save its diagnostic ZIP.');diagnosticPersist(run);diagnosticSnapshot(run);}
async function diagnosticCheck(run) {
  const began=performance.now(),controller=new AbortController(),abort=()=>controller.abort();run.controller.signal.addEventListener('abort',abort,{once:true});const timer=setTimeout(abort,15000);let budget=0;
  try{for(const [path,phase,authenticated]of /** @type {Array<[string,string,boolean]>} */([['/healthz','connect',false],['/readyz','readiness',false],['/api/v1/me','auth',true]])){if(authenticated&&!run.token)continue;if(controller.signal.aborted||performance.now()-began>=15000)break;
      const start=performance.now();let status=0,failure=null;try{const response=await fetch(path,{headers:authenticated?{Authorization:'Bearer '+run.token}:{},credentials:'omit',redirect:'error',cache:'no-store',signal:controller.signal});status=response.status;const reader=response.body?.getReader();if(reader){try{for(;;){const value=await reader.read();if(value.done)break;budget+=value.value.length;if(budget>2097152){controller.abort();break;}}}finally{reader.cancel().catch(()=>{});reader.releaseLock();}}}catch(_){failure=controller.signal.aborted?'cancelled':'browser_network';}
      if(!diagnosticCurrent(run))return;const base=run.capture.events[run.capture.events.length-1]||{run_id:CinemaDiagnostics.uuid(),sequence:'0',utc:run.capture.captured_at,elapsed_ms:0};const event={...base,run_id:run.checkRun||(run.checkRun=CinemaDiagnostics.uuid()),sequence:String(run.checkSequence=(run.checkSequence||0)+1),utc:new Date().toISOString().slice(0,19)+'Z',domain:'network',kind:'request',facts:CinemaDiagnostics.facts({phase,status,duration_ms:Math.round(performance.now()-start),observed:!!status,...(failure?{failure}:{})})};run.capture.events.push(event);run.connection.push(event);
    }diagnosticMessage(run,'Checks recorded. Browser APIs cannot distinguish DNS, TCP and TLS failures; an HTTP response proves only the observed request.');
  }finally{clearTimeout(timer);run.controller.signal.removeEventListener('abort',abort);diagnosticCoverage(run);}
}
function closeDiagnostics(retire=false) {
  const run=DIAGNOSTIC_REPORT;if(!run)return;
  if(!retire)diagnosticPersist(run);run.controller.abort();clearTimeout(run.pollTimer);if(run.qrUrl)URL.revokeObjectURL(run.qrUrl);run.root.remove();document.body.style.overflow=run.previousOverflow;DIAGNOSTIC_REPORT=null;
  if(retire)CinemaDiagnostics.stopReproduction();if(run.opener?.isConnected)run.opener.focus();
}
function cinemaDiagnosticsRemoteBind() {
  const run=DIAGNOSTIC_REPORT;if(!run||!diagnosticCurrent(run))return false;
  CinemaRemote.registerScope({id:'diagnostics:'+run.capture.id,root:run.root,category:'unsupported',back:()=>{closeDiagnostics();return'applied';},home:()=>{closeDiagnostics();return'applied';}});
  for(const element of run.root.querySelectorAll('button,input,textarea,select,summary')){if(!element.dataset.diagnostic)continue;CinemaRemote.registerAction({id:'diagnostics:'+element.dataset.diagnostic,element,label:element.textContent||element.getAttribute('aria-label')||element.dataset.diagnostic,localOnly:true,activate:()=>{element.click();return'applied';}});}return true;
}
window.addEventListener("cinema-diagnostic-auth",diagnosticAuthChanged);
window.CinemaOpenDiagnostics=showDiagnostics;
diagnosticAuthChanged();
