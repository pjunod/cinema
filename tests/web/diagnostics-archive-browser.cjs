"use strict";
// Actual shipped report dialog and downloaded ZIP, using disposable fixture
// authority. NODE_PATH supplies Playwright; no Cinema/support service is used.
const {chromium}=require('playwright');
const {createServer}=require('node:http');
const fs=require('node:fs'),path=require('node:path'),assert=require('node:assert/strict');
const {createHash}=require('node:crypto');
const requests=[];
const scripts=['core/diagnostics-wire.js','core/diagnostics-hash.js','core/diagnostics-store.js','core/diagnostics-recorder.js','core/diagnostics-export.js','pages/diagnostics.js'];
const root=path.resolve('crates/plurxd/src/web');
const server=createServer((req,res)=>{
  requests.push(req.url);
  const asset=scripts.find(file=>req.url==='/'+file);
  if(asset){res.setHeader('Content-Type','text/javascript');res.end(fs.readFileSync(path.join(root,asset)));return;}
  if(req.url==='/api/v1/diagnostics/capabilities'){
    res.setHeader('Content-Type','application/json');res.end(JSON.stringify({server_time_ms:Date.now(),support:{configured:true,origin:'https://support.example'}}));return;
  }
  if(req.url==='/api/v1/diagnostics/snapshots'&&req.method==='POST'){
    res.setHeader('Content-Type','application/json');
    res.end(JSON.stringify({id:'00000000-0000-4000-8000-000000000002'}));return;
  }
  if(req.url.endsWith('/diagnostics/history')&&req.method==='POST'){
    const refusal={run_id:'00000000-0000-4000-8000-000000000001',sequence:'1',
      utc:'2026-12-29T16:47:44Z',elapsed_ms:0,domain:'network',kind:'request',
      facts:{method:'GET',route:'playback',status:503,code:'media_owner_transition',duration_ms:42,correlation:'s-'+'a'.repeat(64)}};
    const end={...refusal,sequence:'2',domain:'producer',kind:'terminal',
      facts:{state:'stopped',correlation:refusal.facts.correlation,terminal_cause:'control_expired'}};
    const sessions={};
    for(const [letter,time] of [['b','16:47:44'],['c','16:53:51'],['d','16:54:00']]){
      const label='s-'+letter.repeat(64);
      const at='2026-12-29T'+time+'Z';
      const seq=letter==='b'?1:letter==='c'?4:7;
      const request={...refusal,sequence:String(seq),utc:at,facts:{...refusal.facts,code:letter==='c'?'response_state_changed':refusal.facts.code,correlation:label}};
      sessions[label]={device:letter==='d'?'Android':'Apple TV',events:[
        request,
        {...end,sequence:String(seq+1),utc:at,facts:{...end.facts,correlation:label}},
        {...request,sequence:String(seq+2),utc:new Date(Date.parse(at)+2000).toISOString().replace('.000Z','Z'),facts:{...request.facts,status:410,code:'media_session_ended'}}
      ]};
    }
    res.setHeader('Content-Type','application/json');
    res.end(JSON.stringify({coverage:'partial',sessions}));return;
  }
  if(req.url.startsWith('/api/v1/diagnostics/snapshots/')&&req.method==='GET'){
    const refusal={run_id:'00000000-0000-4000-8000-000000000001',sequence:'1',
      utc:'2026-12-29T16:47:44Z',elapsed_ms:0,domain:'network',kind:'request',
      facts:{method:'GET',route:'playback',status:503,code:'media_owner_transition',duration_ms:42,correlation:'s-'+'a'.repeat(64)}};
    const end={...refusal,sequence:'2',domain:'producer',kind:'terminal',
      facts:{state:'stopped',correlation:refusal.facts.correlation,terminal_cause:'control_expired'}};
    res.setHeader('Content-Type','application/json');
    setTimeout(()=>res.end(JSON.stringify({version:'cinema.diagnostics.v1',state:'partial',
      events:[refusal,end],components:[{name:'server',state:'complete'},{name:'workers',state:'partial',reason:'peer_unavailable'}]})),450);
    return;
  }
  if(req.url.startsWith('/api/')){res.writeHead(503,{'Content-Type':'application/json'});res.end('{"error":"offline"}');return;}
  res.setHeader('Content-Type','text/html');res.end('<!doctype html><body><button id="open" onclick="CinemaOpenDiagnostics()">Report a problem</button><script>let TOKEN=null,ME=null,AUTH_GENERATION=1,SERVER={version:"fixture",build:"fixture",instance_id:"archive-fixture"};function layoutId(){return "catalog"}function browserLabel(){return "browser"}async function api(p,o={}){const r=await fetch("/api/v1"+p,{...o,body:o.body?JSON.stringify(o.body):undefined});if(!r.ok)throw new Error("Offline");return r.json()}</script>'+scripts.map(file=>'<script src="/'+file+'"></script>').join(''));
});
function unzip(bytes){
  const files=new Map();let offset=0;
  while(bytes.readUInt32LE(offset)===0x04034b50){
    assert.equal(bytes.readUInt16LE(offset+8),0);const length=bytes.readUInt32LE(offset+18),nameLength=bytes.readUInt16LE(offset+26),extra=bytes.readUInt16LE(offset+28);
    const name=bytes.subarray(offset+30,offset+30+nameLength).toString(),start=offset+30+nameLength+extra;
    assert(!files.has(name));assert(!name.includes('..'));files.set(name,bytes.subarray(start,start+length));offset=start+length;
  }
  assert.equal(bytes.readUInt32LE(offset),0x02014b50);return files;
}
let browser;
(async()=>{
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  browser=await chromium.launch({executablePath:process.env.CHROME_BIN||'/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',headless:true});
  const results=[];
  for(const signedIn of [false,true]){
    const context=await browser.newContext({acceptDownloads:true}),page=await context.newPage();const errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    await page.goto('http://127.0.0.1:'+server.address().port);
    if(signedIn)await page.evaluate(async()=>{TOKEN='disposable-fixture';ME={id:4,is_admin:false};await diagnosticProvisionForCurrentAccount()});
    await page.evaluate(()=>CinemaDiagnostics.record('network','error',{failure:'tls',url:'https://CANARY_ADDRESS/?token=CANARY_SECRET',message:'CANARY_PRIVATE'}));
    await page.click('#open');await page.locator('[data-diagnostic="export"]').waitFor();
    assert.equal(await page.getByText('Send report',{exact:true}).count(),0);
    assert.equal(await page.locator('[data-diagnostic="origin"]').count(),0);
    const option=page.locator('[data-diagnostic="incident"]');
    assert(await option.isHidden());
    if(signedIn){
      await page.evaluate(async()=>{closeDiagnostics();ME.is_admin=true;await showDiagnostics()});
      await option.locator('summary').click();
      await page.fill('[data-diagnostic="since"]','2026-12-29T16:46:00');
      await page.fill('[data-diagnostic="until"]','2026-12-29T16:55:00');
      await page.click('[data-diagnostic="search"]');
      const matches=page.locator('[data-diagnostic="matches"] label').filter({hasText:'Apple TV'});
      await matches.first().waitFor({timeout:4000});
      assert.equal(await matches.count(),2);
      for(const match of await matches.all())await match.click();
      await page.fill('[data-diagnostic="description"]','x'.repeat(4000));
      await page.click('[data-diagnostic="historical"]');
      await page.locator('[data-diagnostic="result"]').filter({hasText:'Shorten the description'}).waitFor();
      await page.fill('[data-diagnostic="description"]','Playback stopped');
      const pending=page.waitForEvent('download');
      await page.click('[data-diagnostic="historical"]');
      const zip=unzip(fs.readFileSync(await (await pending).path()));
      const history=zip.get('server-events.jsonl').toString().trim().split('\n').map(JSON.parse);
      assert.deepEqual(history.filter(e=>e.facts.status).map(e=>e.facts.status),[503,410,503,410]);
      assert.deepEqual(history.filter(e=>e.facts.status===503).map(e=>e.facts.code),['media_owner_transition','response_state_changed']);
      assert.equal(history.filter(e=>e.facts.terminal_cause).length,2);
      assert.deepEqual(history.map(e=>Number(e.sequence)),[1,2,3,4,5,6]);
      assert.equal(new Set(history.map(e=>e.facts.correlation)).size,2);
      assert(!history.some(e=>e.facts.correlation==='s-'+'d'.repeat(64)));
      assert.match(zip.get('description.txt').toString(),/16:46:00.*16:55:00/);
      const report=JSON.parse(zip.get('manifest.json'));
      assert.equal(report.components.find(c=>c.name==='server').state,'partial');
      for(const file of report.files)assert.equal(file.sha256,createHash('sha256').update(zip.get(file.name)).digest('hex'));
      // Changing the interval invalidates the previous selection. A successful
      // lookup with no rows must carry its window and gap into the actual ZIP.
      await page.route('**/diagnostics/history',route=>route.fulfill({json:{coverage:'empty',sessions:{}}}));
      await page.fill('[data-diagnostic="since"]','2026-12-29T16:45:00');
      assert(await page.isHidden('[data-diagnostic="historical"]'));
      await page.click('[data-diagnostic="search"]');
      await page.locator('[data-diagnostic="result"]').filter({hasText:'No matching playback'}).waitFor();
      const empty=page.waitForEvent('download');
      await page.click('[data-diagnostic="historical"]');
      const gap=unzip(fs.readFileSync(await (await empty).path()));
      assert.match(gap.get('description.txt').toString(),/No matching playback/);
      assert(!gap.has('server-events.jsonl'));
      assert.equal(JSON.parse(gap.get('manifest.json')).components.find(c=>c.name==='server').state,'unavailable');
      await page.route('**/diagnostics/history',route=>route.abort());
      await page.click('[data-diagnostic="search"]');
      await page.locator('[data-diagnostic="result"]').filter({hasText:'unavailable'}).waitFor();
      const failed=page.waitForEvent('download');
      await page.click('[data-diagnostic="historical"]');
      const offline=unzip(fs.readFileSync(await (await failed).path()));
      assert.match(offline.get('description.txt').toString(),/history unavailable/);
      assert(!offline.has('server-events.jsonl'));
      await page.evaluate(async()=>{closeDiagnostics();ME.is_admin=false;await showDiagnostics()});
    }
    await page.fill('[data-diagnostic="description"]','Cannot sign in; expected the library');
    const identity=await page.evaluate(()=>DIAGNOSTIC_REPORT.capture.id);
    const downloadPromise=page.waitForEvent('download');await page.click('[data-diagnostic="export"]');
    const download=await downloadPromise;assert.equal(download.suggestedFilename(),'cinema-report-'+identity+'.zip');
    const bytes=fs.readFileSync(await download.path()),files=unzip(bytes),manifest=JSON.parse(files.get('manifest.json'));
    assert.equal(manifest.report_id,identity);assert.equal(manifest.scope,signedIn?'viewer':'anonymous');
    assert.equal(files.get('description.txt').toString(),'Cannot sign in; expected the library');
    assert(files.get('summary.txt').toString().includes(identity));assert(files.has('client-events.jsonl'));
    if(signedIn){
      const [serverEvent,terminal]=files.get('server-events.jsonl').toString().trim().split('\n').map(line=>JSON.parse(line));
      assert.equal(terminal.facts.terminal_cause,'control_expired');
      assert.equal(serverEvent.facts.code,'media_owner_transition');
      assert.equal(serverEvent.facts.status,503);
      assert.equal(serverEvent.facts.correlation,'s-'+'a'.repeat(64));
      assert.equal(manifest.components.find(c=>c.name==='workers').reason,'peer_unavailable');
    }else{
      assert(!files.has('server-events.jsonl'));
      assert(!requests.some(url=>url.includes('/diagnostics/snapshots')));
    }
    assert(!bytes.includes(Buffer.from('CANARY')));assert.equal(manifest.privacy.titles_included,false);
    for(const file of manifest.files){const content=files.get(file.name);assert(content);assert.equal(content.length,file.size_bytes);assert.equal(createHash('sha256').update(content).digest('hex'),file.sha256);}
    assert.deepEqual(errors,[]);results.push({scope:manifest.scope,report:identity,bytes:bytes.length,entries:files.size});await context.close();
  }
  assert(!requests.some(url=>/enrollments|support\/v1|uploads|handoffs/.test(url)));
  console.log(JSON.stringify({result:'passed',checks:['shipped report dialog','admin two-session incident ZIP','empty and disconnected coverage ZIPs','anonymous offline export','signed-in export without enrollment','actual ZIP download','selected incident identity','readable summary and manifest hashes','private canaries excluded','no support requests'],results}));
})().catch(error=>{console.error(error.stack);process.exitCode=1}).finally(async()=>{if(browser)await browser.close();await new Promise(resolve=>server.close(resolve));});
