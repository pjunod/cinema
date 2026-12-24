const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),vm=require('node:vm');
const context=vm.createContext({TextEncoder});
vm.runInContext(fs.readFileSync('crates/plurxd/src/web/core/diagnostics-wire.js','utf8')+'\nglobalThis.wire=CinemaDiagnosticWire;',context);
const fixture=JSON.parse(fs.readFileSync('crates/plurx-core/tests/fixtures/diagnostics-v1.json'));
test('shared diagnostic manifests reject privacy and encoding violations',()=>{
 for(const c of fixture.cases) { let valid=false;try {context.wire.manifest(c.json);valid=true;}catch{}assert.equal(valid,c.valid,c.name); }
});
test('readable summary distinguishes unavailable from zero evidence',()=>{
 const m=context.wire.manifest(fixture.cases[0].json);const s=context.wire.summary(m);
 assert.match(s,/server: unavailable \(connection_failed\)/);assert.doesNotMatch(s,/CANARY_SECRET/);
});
test('shared diagnostic events preserve codec layers and refuse private fields',()=>{
 for(const name of ['diagnostics-events-v1.json','diagnostics-events-codes-v1.json']){
  const fixtures=JSON.parse(fs.readFileSync('crates/plurx-core/tests/fixtures/'+name));
  for(const c of fixtures.cases) { let valid=false;try {context.wire.event(c.json);valid=true;}catch{}assert.equal(valid,c.valid,name+': '+c.name); }
 }
});
test('the wire carries exactly the code list plurx-core validates',()=>{
 const list=JSON.parse(fs.readFileSync('crates/plurx-core/tests/fixtures/diagnostics-codes-v1.json'));
 assert.deepEqual([...context.wire.codes],[...list.codes,...list.reserved]);
 const {embed}=require('../../scripts/diagnostics-codes');
 const source=fs.readFileSync('crates/plurxd/src/web/core/diagnostics-wire.js','utf8');
 assert.equal(embed(source),source,'run scripts/diagnostics-codes --embed');
});
test('a refusal is named by its typed code, never by free text',()=>{
 assert.equal(context.wire.code('hevc_configuration_unverified'),'hevc_configuration_unverified');
 assert.equal(context.wire.code('drm_unsupported'),'drm_unsupported');
 assert.equal(context.wire.code('a_code_this_build_has_never_heard_of'),'unlisted');
 assert.equal(context.wire.code('https://CANARY_HOST/?token=CANARY_SECRET'),'unlisted');
 for(const absent of [null,undefined,'',42,{}])assert.equal(context.wire.code(absent),'untyped');
});
