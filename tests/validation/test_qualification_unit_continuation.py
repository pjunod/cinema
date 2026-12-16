"""Refusal controls for complete command-scoped unit evidence."""
import base64
import copy
import hashlib
import json
import unittest
import shlex
import sys
from unittest.mock import Mock, patch
from validation import mirror_guard
from validation import qualification_unit_continuation as q
from validation import python_unit_receipts as receipts

CANDIDATE = 'b' * 40
COMMAND = 'RUST_MIN_STACK=8388608 $(CARGO) test --locked -p plurx-core --features cluster-read-cost-validation,hiqlite-contract-tests --test store_contract -- --test-threads=1'


def log(text):
    raw = text.encode()
    return {'base64': base64.b64encode(raw).decode(), 'sha256': hashlib.sha256(raw).hexdigest()}


def fixture():
    features = ['cluster-read-cost-validation', 'hiqlite-contract-tests', 'hiqlite-store']
    environment = {'platform': 'linux-x64', 'toolchain': 'rust1.97.1', 'features': features,
                   'runtime': {'test_threads': 1, 'rust_min_stack':8388608,'target':'x86_64-unknown-linux-gnu',
                              'rustc_version':q.RUSTC_VERSION,'profile':{'opt_level':'0','debuginfo':0,'debug_assertions':True,'overflow_checks':True,'test':True}}}
    records=[]; logs={}
    for sequence,name in enumerate(['a','b'],1):
        argv=['/owned/store_contract-deadbeef',name,'--exact','--test-threads=1']
        text='COMMAND '+__import__('json').dumps(argv)+'\nrunning 1 test\ntest '+name+' ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored;\nNATIVE_EXIT 0\n'
        raw=log(text);logs[raw['sha256']]=raw
        records.append({'sequence':sequence,'source_commit':CANDIDATE,'environment':copy.deepcopy(environment),
            'origin':{'kind':'attested-local','identity':'actual owned effort executor','command':shlex.join(argv),
                'execution':{'mode':'local-binary','first_line':1,'build_invocation':COMMAND.replace('$(CARGO)','cargo')+' --no-run',
                    'archive_sha256':'d'*64,'binary_sha256_before':'c'*64,'binary_sha256_after':'c'*64,'features':features,
                    'fingerprint':{'features':__import__('json').dumps(features),'profile':16018505129029273480,'rustc':q.RUSTC_FINGERPRINT,'compile_kind':0,'rustflags':[]},
                    'binary_path':argv[0],'fingerprint_path':'/owned/.fingerprint/plurx-core-deadbeef/test-integration-test-store_contract.json'}},
            'changes':{},'log':{'sha256_ref':raw['sha256']},'exit_code':0,
            'coverage':{'mode':'rust','first_line':2,'last_line':5,'format':'rust-serial','outcomes':{name:'pass'}}})
    item = {'name': 'store_contract:1', 'invocation': COMMAND, 'environment': environment,
            'inventory': {'source_commit': CANDIDATE, 'ids': ['a', 'b'], 'list_log': log('a: test\nb: test\n'),
                          'binary_sha256': 'c' * 64, 'features': features}, 'records': records, 'obligations': []}
    return {'version': 1, 'source_commit': CANDIDATE, 'commands': [item], 'logs': logs}


class CompleteCommandUnitCase(unittest.TestCase):
    def validate(self, proof, commands=None, invalid=()):
        with patch.object(q, 'changed_inputs', return_value=set(invalid)),patch.object(q,'source_archive_digest',return_value='d'*64),patch.object(q,'test_profile',return_value=fixture()['commands'][0]['environment']['runtime']['profile']):
            return q.validate(proof, CANDIDATE, commands=lambda _: commands or {'store_contract:1': COMMAND})

    def test_complete_actual_union_is_pure_and_candidate_bound(self):
        proof = fixture();before = copy.deepcopy(proof)
        result = self.validate(proof)
        self.assertEqual(result['store_contract']['mode'], 'retained-complete-command-union')
        self.assertEqual(proof, before)
        proof['source_commit'] = 'd' * 40
        with self.assertRaises(receipts.ReceiptError): self.validate(proof)

    def test_local_cargo_json_preserves_actual_argv_exit_and_running_artifact(self):
        import json
        command='scripts/require-test-count $(CARGO) test --locked -p hiqlite a --lib -- --exact'
        argv=shlex.split(command.replace('$(CARGO)','cargo'))
        raw='COMMAND '+json.dumps(argv)+'\nRunning unittests src/lib.rs (/owned/hiqlite-deadbeef)\nrunning 1 test\ntest a ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;\nNATIVE_EXIT 0\n'
        record=fixture()['commands'][0]['records'][0]
        record['environment']['features']=[];record['environment']['runtime']['test_threads']='libtest-default'
        record['origin']={'kind':'attested-local','identity':'actual cargo driver','command':shlex.join(argv),
            'execution':{'mode':'local-cargo-json','first_line':1,'historical_name':'transport:2',
                'archive_sha256':'d'*64,'binary_sha256_before':'c'*64,'binary_sha256_after':'c'*64,
                'cargo_artifact':{'reason':'compiler-artifact','target':{'name':'hiqlite'},'features':[],
                    'profile':record['environment']['runtime']['profile'],'executable':'/owned/hiqlite-deadbeef'},
                'cwd':'/owned','fingerprint_path':'/owned/.fingerprint/hiqlite-deadbeef/test-lib-hiqlite.json',
                'fingerprint_observation':'preserved-matching-binary',
                'fingerprint':{'rustc':q.RUSTC_FINGERPRINT,'profile':q.TEST_PROFILE_FINGERPRINTS[0],
                               'compile_kind':0,'rustflags':[],'features':'[]'}}}
        item={'name':'transport:2','invocation':command}
        with patch.object(q,'source_archive_digest',return_value='d'*64):
            self.assertIn('test a ... ok',q.bound_execution(record,item,raw,lambda _: {'transport:2':command}))
            for altered in [raw.replace('NATIVE_EXIT 0','NATIVE_EXIT 101'),
                            raw.replace('Running unittests src/lib.rs (/owned/hiqlite-deadbeef)','Running unittests src/lib.rs (/owned/other-deadbeef)'),
                            raw.replace('NATIVE_EXIT 0','COMMAND []\nNATIVE_EXIT 0')]:
                with self.assertRaises(receipts.ReceiptError):q.bound_execution(record,item,altered,lambda _: {'transport:2':command})
            for key,value in [('rustc',0),('rustflags',['--cfg','hidden']),('compile_kind',1)]:
                altered=copy.deepcopy(record);altered['origin']['execution']['fingerprint'][key]=value
                with self.assertRaises(receipts.ReceiptError):q.bound_execution(altered,item,raw,lambda _: {'transport:2':command})
            altered=copy.deepcopy(record);altered['origin']['execution']['cwd']='/unrelated'
            relative=raw.replace('(/owned/hiqlite-deadbeef)','(hiqlite-deadbeef)')
            with self.assertRaises(receipts.ReceiptError):q.bound_execution(altered,item,relative,lambda _: {'transport:2':command})

    def test_authenticated_executor_interruption_keeps_unknown_native_exit(self):
        record={'exit_code':None,'origin':{'kind':'authenticated-ci','execution':
            {'job_status':'failure','disposition':'executor-interrupted'}}}
        body='test actual ... ok\n⚙️ [runner]: Failed to execute step (but continue-on-error is true): this step has been cancelled: ctx: context deadline exceeded, exec: RUN signal: killed'
        q.require_executor_interrupted(record,body)
        for altered in [body.replace('signal: killed','exit status 1'),body+'\ntest result: ok. 1 passed; 0 failed; 0 ignored;']:
            with self.assertRaises(receipts.ReceiptError):q.require_executor_interrupted(record,altered)
        for key,value in [('exit_code',101)]:
            copy_record=copy.deepcopy(record);copy_record[key]=value
            with self.assertRaises(receipts.ReceiptError):q.require_executor_interrupted(copy_record,body)
        record['origin']['kind']='attested-local'
        with self.assertRaises(receipts.ReceiptError):q.require_executor_interrupted(record,body)

    def test_wal_reference_requires_complete_validated_store_and_exact_isolated_contract(self):
        name='login_token_insert_requires_the_verified_password_version'
        proof=fixture();store=proof['commands'][0];store['records']=store['records'][:1]
        store['inventory']['ids']=[name];store['inventory']['list_log']=log(name+': test\n')
        wal=copy.deepcopy(store);wal.update(name='wal:215',records=[],obligations=[],
            invocation=COMMAND.replace(' -- --test-threads=1',' '+name+' -- --exact --test-threads=1'),
            references=[{'command':'store_contract:1','test_id':name,'policy':'isolated-store-auth-8mib-serial-v1'}])
        proof['commands'].append(wal)
        commands={'store_contract:1':COMMAND,'wal:215':wal['invocation']}
        with patch.object(q,'changed_inputs',return_value=set()),patch.object(q,'bound_execution',return_value=''),patch.object(q,'coverage',return_value={name:'pass'}),patch.object(q,'test_profile',return_value=store['environment']['runtime']['profile']):
            self.assertIn('wal',q.validate(proof,CANDIDATE,commands=lambda _:commands))
            wal['references'][0]['policy']='arbitrary compatibility'
            with self.assertRaises(receipts.ReceiptError):q.validate(proof,CANDIDATE,commands=lambda _:commands)
            wal['references'][0]['policy']='isolated-store-auth-8mib-serial-v1'
            proof['commands'].reverse()
            with self.assertRaises(receipts.ReceiptError):q.validate(proof,CANDIDATE,commands=lambda _:commands)

    def test_authenticated_identity_numbers_are_typed_and_bounded(self):
        self.assertEqual(q.authenticated_ids('run:4954/job:49310'),(4954,49310))
        for identity in ['run:0/job:1','run:01/job:2','run:1/job:0','run:'+'9'*20+'/job:1',
                         'run:1/job:2/extra','run:one/job:two',1,None]:
            with self.assertRaises(receipts.ReceiptError):q.authenticated_ids(identity)

    def test_executor_step_is_actual_make_invocation_not_receipt_argument(self):
        workflow='jobs:\n  cluster_store_legacy:\n    steps:\n      - name: Run Store\n        run: |\n          make cluster-store-check 2>&1 | tee log\n      - name: Record Store\n        run: |\n          python3 -m validation.ci_lane_receipt --command "make cluster-store-check"\n'
        record={'source_commit':CANDIDATE,'origin':{'kind':'authenticated-ci'}}
        lines=['make cluster-store-check','test a ... ok','  ✅ Success - Main Run Store']
        with patch.object(q.retention,'git_bytes',return_value=workflow.encode()):
            self.assertEqual(q.executor_terminal(record,'store_contract',lines,0),(2,True))
        only_receipt=workflow.split('      - name: Run Store',1)[0]+'      - name: Record Store'+workflow.split('      - name: Record Store',1)[1]
        with patch.object(q.retention,'git_bytes',return_value=only_receipt.encode()):
            with self.assertRaises(receipts.ReceiptError):q.executor_terminal(record,'store_contract',lines,0)
        doubled=workflow+'      - name: Second Store\n        run: make cluster-store-check\n'
        with patch.object(q.retention,'git_bytes',return_value=doubled.encode()):
            with self.assertRaises(receipts.ReceiptError):q.executor_terminal(record,'store_contract',lines,0)

    def test_historical_transport_layout_cannot_weaken_current_command_inventory(self):
        source='59440187d0ad16ceec7632f2461493112f3dfc60'
        make='cluster-harness-check: ## old topology\ncluster-transport-recovery-contracts: ## old transport\n'
        def commands(_,target):
            if target in ['cluster-store-check','cluster-wal-check']:return [COMMAND]
            count=8 if target=='cluster-harness-check' else 13
            return ['$(CARGO) test --locked -p plurx-cluster-check case'+str(i)+' --lib -- --exact' for i in range(count)]
        with patch.object(q.retention,'git_bytes',return_value=make.encode()),patch.object(q,'make_commands',side_effect=commands):
            self.assertIn('transport:13',q.historical_canonical(source))
            with self.assertRaises(receipts.ReceiptError):q.canonical(source)
            with self.assertRaises(receipts.ReceiptError):q.historical_canonical(CANDIDATE)

    def test_shared_applicability_manifest_binds_exact_source_and_candidate(self):
        import json
        record=fixture()['commands'][0]['records'][0]
        changes={'input.rs':{'before':'d'*64,'after':'e'*64,'affected_ids':['a'],'reason':'reviewed changed function'}}
        manifest={'source_commit':record['source_commit'],'candidate':CANDIDATE,'changes':changes}
        blob=log(json.dumps(manifest));record['changes']={'sha256_ref':blob['sha256']}
        with patch.object(q.retention,'changed',return_value={'input.rs'}),patch.object(q.retention,'git_bytes',return_value=b'input'),patch.object(q.retention,'digest',side_effect=lambda raw: hashlib.sha256(raw).hexdigest() if raw.startswith(b'{') else 'd'*64):
            # Exact old/current content hashes are still verified after deduplication.
            with self.assertRaises(receipts.ReceiptError):q.changed_inputs(record,CANDIDATE,{blob['sha256']:blob})
            changes['input.rs']['after']='d'*64;blob=log(json.dumps(manifest));record['changes']={'sha256_ref':blob['sha256']}
            self.assertEqual(q.changed_inputs(record,CANDIDATE,{blob['sha256']:blob}),{'a'})
            alias=copy.deepcopy(manifest);alias['changes']['input.rs']['affected_ids']=[];aliased=log(json.dumps(alias))
            with self.assertRaises(receipts.ReceiptError):q.changed_inputs(record,CANDIDATE,{blob['sha256']:aliased})
            for key in ['source_commit','candidate']:
                altered=copy.deepcopy(manifest);altered[key]='a'*40;other=log(json.dumps(altered));record['changes']={'sha256_ref':other['sha256']}
                with self.assertRaises(receipts.ReceiptError):q.changed_inputs(record,CANDIDATE,{other['sha256']:other})
        with self.assertRaises(receipts.ReceiptError):q.changed_inputs(record,CANDIDATE,{})

        dictionary={'format':'source-applicability-dictionary-v1','paths':['input.rs'],
            'hashes':[q.retention.digest(b'old'),q.retention.digest(b'new')],
            'affected_ids':[[]], 'reasons':['reviewed unchanged unit closure']}
        dictionary_blob=log(json.dumps(dictionary))
        manifest={'format':'source-applicability-columns-v1','source_commit':'a'*40,
            'candidate':CANDIDATE,'dictionary':{'sha256_ref':dictionary_blob['sha256']},
            'rows':'0,0,1,0,0\n'}
        manifest_blob=log(json.dumps(manifest))
        proof=fixture();proof['version']=2
        proof['logs'].update({row['sha256']:row for row in [dictionary_blob,manifest_blob]})
        proof['commands'][0]['records'][0].update(source_commit='a'*40,
            changes={'sha256_ref':manifest_blob['sha256']})
        original=copy.deepcopy(proof)
        with patch.object(q,'canonical',return_value={'store_contract:1':COMMAND}):
            expanded=q.expanded_commands(proof,CANDIDATE)
        self.assertEqual(proof,original)
        actual=expanded['commands'][0]['records'][0]
        with patch.object(q.retention,'changed',return_value={'input.rs'}), \
                patch.object(q.retention,'git_bytes',side_effect=lambda source,path:b'new' if source==CANDIDATE else b'old'):
            self.assertEqual(q.changed_inputs(actual,CANDIDATE,proof['logs']),set())
            actual['changes']['input.rs']['after']='f'*64
            with self.assertRaises(receipts.ReceiptError):q.changed_inputs(actual,CANDIDATE,proof['logs'])
        manifest['source_commit']='c'*40;wrong=log(json.dumps(manifest))
        proof['logs'][wrong['sha256']]=wrong
        proof['commands'][0]['records'][0]['changes']={'sha256_ref':wrong['sha256']}
        with patch.object(q,'canonical',return_value={'store_contract:1':COMMAND}),self.assertRaises(receipts.ReceiptError):
            q.expanded_commands(proof,CANDIDATE)

    def test_original_capture_keeps_unknown_observations_and_refuses_substitution(self):
        import json
        argv=['/owned/store_contract-0123456789abcdef','a','--exact','--test-threads=1']
        raw='source_commit '+CANDIDATE+' branch effort/dv-hdr-repair command '+json.dumps(argv)+'\nrunning 1 test\ntest a ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 367 filtered out; finished in 1.00s\ndiagnostic_exit_code 0'
        digest=log(raw)['sha256'];record=fixture()['commands'][0]['records'][0]
        observed={key:None for key in ['archive_sha256','binary_sha256','binary_sha256_after','fingerprint','features','profile','rust_min_stack','test_threads']};observed['exit_code']=0
        record['log']={'sha256_ref':digest};record['coverage']['outcomes']={'a':'pass'}
        record['origin']['command']=shlex.join(argv)
        record['origin']['execution']={'mode':'local-original-capture','first_line':1,'ordinal':0,
            'binding':None,'observed':observed,'compatibility':'reviewed-original-linux-store-v1'}
        item={'name':'store_contract:1','invocation':COMMAND}
        with self.assertRaises(receipts.ReceiptError):q.bound_execution(record,item,raw)
        with patch.dict(q.ORIGINAL_CAPTURES,{digest:{'source':CANDIDATE,'binding':None,'form':'header','blocks':1}},clear=True):
            self.assertIn('test a ... ok',q.bound_execution(record,item,raw))
            for key,value in [('rust_min_stack',8388608),('binary_sha256','c'*64),('features',record['environment']['features'])]:
                altered=copy.deepcopy(record);altered['origin']['execution']['observed'][key]=value
                with self.assertRaises(receipts.ReceiptError):q.bound_execution(altered,item,raw)
            for key,value in [('features',[]),('runtime',{**record['environment']['runtime'],'rust_min_stack':4194304})]:
                altered=copy.deepcopy(record);altered['environment'][key]=value
                with self.assertRaises(receipts.ReceiptError):q.bound_execution(altered,item,raw)
            altered=copy.deepcopy(record);altered['origin']['execution']['binding']=log('{}')
            with self.assertRaises(receipts.ReceiptError):q.bound_execution(altered,item,raw)
            altered=copy.deepcopy(record);altered['origin']['execution']['compatibility']='arbitrary compatibility'
            with self.assertRaises(receipts.ReceiptError):q.bound_execution(altered,item,raw)
            for text in [raw.replace('diagnostic_exit_code 0','diagnostic_exit_code 101'),raw.replace('367 filtered','366 filtered')]:
                with self.assertRaises(receipts.ReceiptError):q.bound_execution(record,item,text)

    def test_original_sidecar_target_exit_and_bulk_selection_are_checked(self):
        import json
        argv=['/owned/store_contract-0123456789abcdef','a','--exact','--test-threads=1']
        raw='COMMAND '+json.dumps(argv)+'\nrunning 1 test\ntest a ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 367 filtered out; finished in 1.00s\nNATIVE_EXIT 0\n'
        digest=log(raw)['sha256'];record=fixture()['commands'][0]['records'][0]
        record['log']={'sha256_ref':digest};record['coverage']['outcomes']={'a':'pass'};record['origin']['command']=shlex.join(argv)
        fp={'rustc':q.RUSTC_FINGERPRINT,'profile':q.TEST_PROFILE_FINGERPRINTS[0],'compile_kind':0,'rustflags':[],
            'features':json.dumps(record['environment']['features']),
            'local':[{'CheckDepInfo':{'dep_info':'debug/.fingerprint/plurx-core-0123456789abcdef/dep-test-integration-test-store_contract'}}]}
        side={'source_commit':CANDIDATE,'branch':'effort/dv-hdr-repair','records':[{'command':argv,'exit_code':0}],
              'fingerprint':fp,'binary_sha256':'c'*64,'binary_sha256_after':'c'*64,'rust_min_stack':8388608,'test_threads':1}
        item={'name':'store_contract:1','invocation':COMMAND}
        def inspect(data,text=raw,form='blocks'):
            binding=log(json.dumps(data));raw_digest=log(text)['sha256']
            altered=copy.deepcopy(record);altered['log']={'sha256_ref':raw_digest}
            observed={key:data.get(key) for key in ['archive_sha256','binary_sha256','binary_sha256_after','fingerprint','features','profile','rust_min_stack','test_threads']}
            observed['exit_code']=data['records'][0]['exit_code'] if form=='blocks' else data.get('exit_code')
            altered['origin']['execution']={'mode':'local-original-capture','first_line':1,'ordinal':0,'binding':binding,
                'observed':observed,'compatibility':'reviewed-original-linux-store-v1'}
            with patch.dict(q.ORIGINAL_CAPTURES,{raw_digest:{'source':CANDIDATE,'binding':binding['sha256'],'form':form,'blocks':1}},clear=True):
                return q.bound_execution(altered,item,text)
        self.assertIn('test a ... ok',inspect(side))
        for field,value in [('rustc',0),('profile',0),('features','[]'),('rustflags',['--cfg','hidden']),('compile_kind',1),
                            ('local',[{'CheckDepInfo':{'dep_info':'debug/.fingerprint/plurx-core-0123456789abcdef/dep-test-integration-test-other'}}])]:
            changed=copy.deepcopy(side);changed['fingerprint'][field]=value
            with self.assertRaises(receipts.ReceiptError):inspect(changed)
        changed=copy.deepcopy(side);changed['records'][0]['exit_code']=101
        with self.assertRaises(receipts.ReceiptError):inspect(changed)
        changed=copy.deepcopy(side);changed['records'][0]['command'][1]='other'
        with self.assertRaises(receipts.ReceiptError):inspect(changed)
        bulk='running 1 test\ntest a ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 1.00s\n'
        data={'source_commit':CANDIDATE,'branch':'effort/dv-hdr-repair','command':[argv[0],'--exact','--test-threads=1','--skip','b'],
              'inventory':['a','b'],'exit_code':0}
        # Bound argv remains the original observed command, including exact skips.
        original=record['origin']['command'];record['origin']['command']=shlex.join(data['command'])
        self.assertIn('test a ... ok',inspect(data,bulk,'bulk'))
        with self.assertRaises(receipts.ReceiptError):inspect(data,bulk.replace('1 filtered out','2 filtered out'),'bulk')
        changed=copy.deepcopy(data);changed['command']+=['--skip','b'];record['origin']['command']=shlex.join(changed['command'])
        with self.assertRaises(receipts.ReceiptError):inspect(changed,bulk,'bulk')
        record['origin']['command']=shlex.join(data['command'])
        changed=copy.deepcopy(data);changed['inventory'].append('c')
        with self.assertRaises(receipts.ReceiptError):inspect(changed,bulk,'bulk')
        changed=copy.deepcopy(data);changed['command'][-1]='a';record['origin']['command']=shlex.join(changed['command'])
        with self.assertRaises(receipts.ReceiptError):inspect(changed,bulk,'bulk')
        record['origin']['command']=original
        # The newer immutable cohort has unframed whole native logs and separate
        # actual executor/compiler observations. Exercise its full admission path.
        def effort_fixture(**alterations):
            proof = fixture(); item = proof['commands'][0]
            env = item['environment']; binary = argv[0]
            profile = env['runtime']['profile']; pins = {}; captures = []; rows = [{} for _ in range(5)]
            def put(key, value):
                text = value if isinstance(value, str) else json.dumps(value)
                blob = log(text); proof['logs'][blob['sha256']] = blob
                pins[key] = blob['sha256']; return blob['sha256']
            records = []
            for ordinal in range(6, 21):
                name = 'case' + str(ordinal)
                failed = ordinal == 20
                text = ('\nrunning 1 test\ntest ' + name + ' ... '
                    + ('\nthread panicked at fixture\nFAILED\n' if failed else 'ok\n')
                    + 'test result: ' + ('FAILED. 0 passed; 1 failed' if failed else 'ok. 1 passed; 0 failed')
                    + '; 0 ignored; 0 measured; 371 filtered out; finished in 1.00s\n')
                blob = log(text); proof['logs'][blob['sha256']] = blob
                actual_argv = [binary, name, '--exact', '--nocapture', '--test-threads=1']
                row = {'index': ordinal, 'test_id': name, 'suite': 'store_contract', 'argv': actual_argv,
                    'actual_features': env['features'], 'actual_profile': profile,
                    'runtime': {'RUST_MIN_STACK': '8388608', 'RUST_TEST_THREADS': None, 'test_threads': 1},
                    'native_exit': 101 if failed else 0, 'observed_exit': 101 if failed else 0,
                    'log_sha256': blob['sha256'], 'log_bytes': len(text.encode()),
                    'binary_sha256_before': 'c'*64, 'binary_sha256_after': 'c'*64,
                    'fingerprint': fp, 'fingerprint_path': '/owned/.fingerprint/plurx-core-0123456789abcdef/test-integration-test-store_contract.json',
                    'fingerprint_sha256_before': 'e'*64, 'cancelled_signals': [], 'cleanup_errors': []}
                if not failed or alterations.get('invent_failed_fingerprint'):
                    row['fingerprint_sha256_after'] = 'e'*64
                rows.append(row); captures.append((ordinal, name, blob['sha256']))
                record = copy.deepcopy(item['records'][0])
                record.update(sequence=ordinal, source_commit=CANDIDATE, exit_code=row['native_exit'],
                    log={'sha256_ref': blob['sha256']}, coverage={'mode': 'rust', 'first_line': 1,
                        'last_line': len(text.splitlines()), 'format': 'rust-serial',
                        'outcomes': {name: 'fail' if failed else 'pass'}})
                record['origin'].update(command=shlex.join(actual_argv), execution={
                    'mode': 'original-effort-native', 'first_line': 1, 'ordinal': ordinal})
                records.append(record)
            compiler_text = json.dumps({'reason': 'compiler-artifact', 'executable': binary,
                'target': {'name': alterations.get('compiler_target', 'store_contract'), 'kind': ['test']},
                'features': env['features'], 'profile': profile}) + '\n' + json.dumps({'reason': 'build-finished', 'success': True}) + '\n'
            put('compiler_stdout', compiler_text)
            put('compiler_binding', {'source_commit': CANDIDATE, 'archive_sha256': 'd'*64,
                'action': 1, 'compiler_exit': 0, 'unit_bodies_executed': 0, 'refusal': None,
                'bounded_stdout_sha256': pins['compiler_stdout'], 'bounded_stdout_bytes': len(compiler_text.encode()),
                'argv': ['cargo', 'test', '--no-run', '--message-format=json', '--locked', '-p', 'plurx-core',
                    '--features', q.STORE_FEATURES, '--test', 'store_contract']})
            unit = {'source_commit': CANDIDATE, 'branch': 'effort/dv-hdr-repair',
                'source_archive_sha256': 'd'*64, 'compiler_inventory_sha256': 'f'*64,
                'source_review_sha256': '9'*64, 'unit_bodies_selected': 20,
                'prior_applicable_passing_bodies_selected': 0, 'source_clean_before': True,
                'state': 'failed', 'commands': rows, 'observed_outcomes': [{} for _ in range(19)],
                'cancelled_signals': [], 'finished_utc': '2026-10-16T03:51:28+00:00'}
            if alterations.get('invent_source_clean_after'): unit['source_clean_after'] = True
            put('unit_result', unit)
            put('source_observation', {'source_commit': CANDIDATE, 'source_archive_sha256': 'd'*64,
                'compiler_inventory_sha256': 'f'*64, 'state': 'PASS', 'unit_bodies_executed': 0,
                'source_clean_before': True, 'source_clean_after': True, 'cancelled_signals': [],
                'started_utc': '2026-10-16T03:53:46+00:00'})
            for label, exit_code in [('unit', 1), ('source_observation', 0)]:
                put(label + '_driver', 'original ' + label + ' driver')
                log_key = 'unit_controller_log' if label == 'unit' else 'source_observation_log'
                put(log_key, 'original ' + label + ' controller stdout')
                put(label + '_controller', {'source_commit': CANDIDATE, 'branch': 'effort/dv-hdr-repair',
                    'compiler_inventory_sha256': 'f'*64, 'source_review_sha256': '9'*64,
                    'state': 'finished', 'refusal': None, 'remote_completion_observed': True,
                    'remote_completion_unknown': False, 'remote_wrapper_exit': exit_code,
                    'observed_ssh_exit': exit_code, 'driver_sha256': pins[label + '_driver'],
                    'driver_sha256_after': pins[label + '_driver'], 'log_sha256': pins[log_key],
                    'cleanup_errors': [], 'cancelled_signals': []})
            for record in records:
                record['origin']['execution']['bindings'] = {key: {'sha256_ref': value} for key, value in pins.items()}
            repair = copy.deepcopy(fixture()['commands'][0]['records'][0]); name = captures[-1][1]
            repair_argv = ['/owned/store_contract-deadbeef', name, '--exact', '--test-threads=1']
            text = 'COMMAND ' + json.dumps(repair_argv) + '\nrunning 1 test\ntest ' + name + ' ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored;\nNATIVE_EXIT 0\n'
            blob = log(text); proof['logs'][blob['sha256']] = blob
            repair.update(sequence=21, log={'sha256_ref': blob['sha256']})
            repair['origin']['command'] = shlex.join(repair_argv)
            repair['coverage']['outcomes'] = {name: 'pass'}
            item['records'] = records + [repair]
            names = [entry[1] for entry in captures]
            item['inventory']['ids'] = names; item['inventory']['list_log'] = log(''.join(name + ': test\n' for name in names))
            item['obligations'] = [{'sequence': 20, 'category': 'native-failure'}]
            return proof, {'source': CANDIDATE, 'compiler_inventory': 'f'*64, 'pins': pins, 'captures': captures}
        proof, policy = effort_fixture()
        with patch.object(q, 'EFFORT_NATIVE_CAPTURE', policy):
            self.assertIn('store_contract', self.validate(proof))
            for change in ['omit-pass', 'omit-failure', 'reorder', 'omit-repair', 'omit-obligation', 'slice', 'exit', 'false-exit', 'true-exit', 'binding']:
                altered = copy.deepcopy(proof); item = altered['commands'][0]
                if change == 'omit-pass': item['records'].pop(0)
                elif change == 'omit-failure': item['records'].pop(-2)
                elif change == 'reorder': item['records'][0]['sequence'], item['records'][1]['sequence'] = 7, 6
                elif change == 'omit-repair': item['records'].pop()
                elif change == 'omit-obligation': item['obligations'] = []
                elif change == 'slice': item['records'][0]['coverage']['first_line'] = 2
                elif change == 'exit': item['records'][-2]['exit_code'] = 0
                elif change == 'false-exit': item['records'][0]['exit_code'] = False
                elif change == 'true-exit': item['records'][0]['exit_code'] = True
                else: item['records'][0]['origin']['execution']['bindings']['unit_driver']['sha256_ref'] = '0'*64
                with self.subTest(effort_capture=change), self.assertRaises(receipts.ReceiptError): self.validate(altered)
            altered = copy.deepcopy(proof); altered['commands'][0]['invocation'] = COMMAND.replace('--test store_contract', '--test other')
            with self.assertRaises(receipts.ReceiptError):
                self.validate(altered, commands={'store_contract:1': altered['commands'][0]['invocation']})
        for alterations in [{'invent_failed_fingerprint': True}, {'invent_source_clean_after': True}, {'compiler_target': 'other'}]:
            altered, policy = effort_fixture(**alterations)
            with patch.object(q, 'EFFORT_NATIVE_CAPTURE', policy), self.subTest(effort_capture=alterations), self.assertRaises(receipts.ReceiptError):
                self.validate(altered)

    def test_original_unknown_exit_failure_needs_its_exact_obligation(self):
        record=fixture()['commands'][0]['records'][0];record['exit_code']=None
        record['origin']['execution']['mode']='local-original-capture'
        record['log']={'sha256_ref':'810a808e88213d60a1ff5647dda57cf36a93f46cdb26acab0629db5bf67a0f04'}
        record['coverage']['outcomes']={'a':'fail'}
        item={'invocation':COMMAND,'obligations':[{'sequence':record['sequence'],'category':'native-failure-exit-unrecorded'}]}
        body='test a ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored;'
        q.completion_obligations(item,[record],{'a':'pass'},{record['sequence']:body})
        for category in ['native-failure','executor-interrupted','arbitrary waiver']:
            altered=copy.deepcopy(item);altered['obligations'][0]['category']=category
            with self.assertRaises(receipts.ReceiptError):q.completion_obligations(altered,[record],{'a':'pass'},{record['sequence']:body})
        for value in [0,101]:
            altered=copy.deepcopy(record);altered['exit_code']=value
            with self.assertRaises(receipts.ReceiptError):q.completion_obligations(item,[altered],{'a':'pass'},{record['sequence']:body})
        altered=copy.deepcopy(record);altered['log']['sha256_ref']='c'*64
        with self.assertRaises(receipts.ReceiptError):q.completion_obligations(item,[altered],{'a':'pass'},{record['sequence']:body})
        altered=copy.deepcopy(item);altered['obligations']=[]
        with self.assertRaises(receipts.ReceiptError):q.completion_obligations(altered,[record],{'a':'pass'},{record['sequence']:body})

    def test_original_cohort_cannot_omit_failure_capture_or_reorder_ordinals(self):
        rows=[];ordered=list(q.ORIGINAL_CAPTURES);ordered[1],ordered[2]=ordered[2],ordered[1]
        lineage={'39ed30d207e8b03c52b5401103f880a54960a552c4167ce9fcbbed57a68fb919',
                 'e402da6e8ed9c8bfe50fcfc549b09be033fca651178bd1cef6812f6c00cb3b44'}
        rows.append({'sequence':1,'log':{'sha256_ref':'f4de403db2e806a1894a3434dbd8edb5dd886ccafeeca37c5f0e49a127dffdf2'},
                     'origin':{'kind':'authenticated-ci','execution':{'mode':'cargo-command'}}})
        for digest in ordered:
            if digest in lineage:continue
            for ordinal in range(q.ORIGINAL_CAPTURES[digest]['blocks']):
                rows.append({'sequence':len(rows)+1,'log':{'sha256_ref':digest},
                    'origin':{'execution':{'mode':'local-original-capture','ordinal':ordinal}}})
        lineage_rows=[{'sequence':index+1,'log':{'sha256_ref':digest},
            'origin':{'execution':{'mode':'local-original-capture','ordinal':0}}}
            for index,digest in enumerate([digest for digest in ordered if digest in lineage])]
        q.complete_original_capture_ordinals(lineage_rows)
        with self.assertRaises(receipts.ReceiptError):q.complete_original_capture_ordinals(rows+lineage_rows)
        q.complete_original_capture_ordinals(rows)
        for altered in [rows[:2]+rows[3:],rows[:1]+rows[2:],rows[1:]]:
            with self.assertRaises(receipts.ReceiptError):q.complete_original_capture_ordinals(altered)
        altered=copy.deepcopy(rows);altered[1]['sequence'],altered[2]['sequence']=altered[2]['sequence'],altered[1]['sequence']
        with self.assertRaises(receipts.ReceiptError):q.complete_original_capture_ordinals(altered)
        altered=copy.deepcopy(rows);altered.append(copy.deepcopy(rows[-1]))
        with self.assertRaises(receipts.ReceiptError):q.complete_original_capture_ordinals(altered)

    def test_historical_global_and_job_compiler_overrides_refuse(self):
        workflow='env:\n  CARGO_TERM_COLOR: always\njobs:\n  cluster_wal:\n    runs-on: [self-hosted, Linux, X64, lab]\n    steps:\n      - uses: https://github.com/dtolnay/rust-toolchain@4716b85f2fac3e324e64fa2810f6b5c3905760a5\n'
        blobs={'.github/actions/cargo-cache/action.yml':b'cache','rust-toolchain.toml':b'toolchain'}
        hashes={b'cache':'b22fa9dcb68f0cb063ae9de4f80a420631d19f61af60b32e1c6b47e2d9aadb43',b'toolchain':'03cbfb27fcdc8253524b3e4c71c832457a504f7e9b1da5e6220178404b77f4e4'}
        with patch.object(q.retention,'git_bytes',side_effect=lambda _,path:blobs.get(path)),patch.object(q.retention,'digest',side_effect=lambda raw:hashes[raw]):
            q.historical_rust_environment_contract(CANDIDATE,workflow,'wal')
            for altered in [workflow.replace('  CARGO_TERM_COLOR: always','  CARGO_TERM_COLOR: always\n  RUSTFLAGS: --cfg hidden'),
                            workflow.replace('    steps:','    env:\n      RUSTC: /unbound/compiler\n    steps:'),
                            workflow.replace('    steps:','    env:\n      CARGO_BUILD_RUSTC: /unbound/compiler\n    steps:'),
                            workflow+'      - run: export RUSTC=/unbound/compiler\n',
                            workflow.replace('    steps:', '    env: {RUSTC: /unbound/compiler}\n    steps:')]:
                with self.assertRaises(receipts.ReceiptError):q.historical_rust_environment_contract(CANDIDATE,altered,'wal')

    def test_pending_non_rust_enrollment_is_refused_before_any_adoption(self):
        proof=fixture();item=proof['commands'][0]
        for kind in ['validation','operations','android_jvm']:
            item['name']=kind;item['invocation']=q.COMMANDS[kind]
            with self.assertRaisesRegex(receipts.ReceiptError,'pending non-Rust'):
                self.validate(proof,{kind:q.COMMANDS[kind]})

    def test_no_explicit_features_accepts_actual_empty_feature_graph(self):
        proof=fixture();item=proof['commands'][0]
        command=COMMAND.replace(' --features cluster-read-cost-validation,hiqlite-contract-tests','')
        item['invocation']=command;item['environment']['features']=[];item['inventory']['features']=[]
        for record in item['records']:
            record['environment']['features']=[]
            witness=record['origin']['execution'];witness['features']=[]
            witness['fingerprint']['features']='[]'
            witness['build_invocation']=command.replace('$(CARGO)','cargo')+' --no-run'
        self.assertEqual(self.validate(proof,{'store_contract:1':command})['store_contract']['mode'],
                         'retained-complete-command-union')

    def test_missing_command_and_wrong_invocation_refuse(self):
        for mutate in [lambda p: p['commands'][0].update(invocation=COMMAND+' --ignored'),
                       lambda p: p['commands'][0].update(name='wal:99')]:
            proof=fixture();mutate(proof)
            with self.assertRaises(receipts.ReceiptError):self.validate(proof)
        with self.assertRaises(receipts.ReceiptError):
            self.validate(fixture(), {'store_contract:1': COMMAND, 'store_contract:2': COMMAND+' --lib'})

    def test_native_inventory_filter_and_binary_identity_are_required(self):
        for mutate in [lambda i:i.update(ids=['a']),lambda i:i.update(binary_sha256='unknown'),
                       lambda i:i.update(source_commit='d'*40),lambda i:i.update(list_log=log('a: test\na: test\n'))]:
            proof=fixture();mutate(proof['commands'][0]['inventory'])
            with self.assertRaises(receipts.ReceiptError):self.validate(proof)

    def test_runtime_stack_thread_and_feature_mismatch_refuse(self):
        for key,value in [('rust_min_stack',None),('test_threads',8)]:
            proof=fixture();proof['commands'][0]['environment']['runtime'][key]=value
            with self.assertRaises(receipts.ReceiptError):self.validate(proof)
        proof=fixture();proof['commands'][0]['records'][0]['environment']['features']=[]
        with self.assertRaises(receipts.ReceiptError):self.validate(proof)

        import json
        proof=fixture();default=proof['commands'][0]
        default['invocation']=COMMAND.removesuffix(' -- --test-threads=1')
        default['environment']['runtime']['test_threads']='libtest-default'
        proof['logs']={}
        for row in default['records']:
            row['environment']['runtime']['test_threads']='libtest-default'
            row['origin']['execution']['harness_environment']={'RUST_TEST_THREADS':None}
            words=shlex.split(row['origin']['command']);words.remove('--test-threads=1')
            row['origin']['command']=shlex.join(words)
            name=next(iter(row['coverage']['outcomes']))
            raw=log('COMMAND '+json.dumps(words)+'\nrunning 1 test\ntest '+name+' ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored;\nNATIVE_EXIT 0\n')
            row['log']={'sha256_ref':raw['sha256']};proof['logs'][raw['sha256']]=raw
        self.assertIn('store_contract',self.validate(proof,commands={'store_contract:1':default['invocation']}))

        item=fixture()['commands'][0]
        item['invocation']=COMMAND.removesuffix(' -- --test-threads=1')
        record=item['records'][0]
        record['environment']['runtime']['test_threads']='libtest-default'
        record['origin']['execution']['harness_environment']={'RUST_TEST_THREADS':None}
        argv=['/owned/store_contract-deadbeef','a','--exact','--nocapture']
        def inspect(changed=record, words=argv, terminal='test result: ok. 1 passed; 0 failed; 0 ignored;'):
            changed=copy.deepcopy(changed);changed['origin']['command']=shlex.join(words)
            raw='COMMAND '+json.dumps(words)+'\nrunning 1 test\ntest a ... ok\n'+terminal+'\nNATIVE_EXIT 0\n'
            with patch.object(q,'source_archive_digest',return_value='d'*64):
                return q.bound_execution(changed,item,raw)
        self.assertIn('test a ... ok',inspect())
        for words in [argv+['--test-threads=1'],argv+['--exact'],argv+['--skip','b'],
                      argv+['b'],argv+['--list'],argv+['--ignored'],argv+['--bench'],
                      argv+['--unknown'],argv[0:2]+['--nocapture']]:
            with self.subTest(words=words),self.assertRaises(receipts.ReceiptError):inspect(words=words)
        for terminal in ['', 'test result: ok. 0 passed; 0 failed; 0 ignored;',
                         'test result: ok. 1 passed; 0 failed; 0 ignored;\ntest result: ok. 0 passed; 0 failed; 0 ignored;']:
            with self.subTest(terminal=terminal),self.assertRaises(receipts.ReceiptError):inspect(terminal=terminal)
        missing=copy.deepcopy(record);del missing['origin']['execution']['harness_environment']
        overridden=copy.deepcopy(record);overridden['origin']['execution']['harness_environment']['RUST_TEST_THREADS']='1'
        serial=copy.deepcopy(record);serial['environment']['runtime']['test_threads']=1
        for altered in [missing,overridden,serial]:
            with self.assertRaises(receipts.ReceiptError):inspect(changed=altered)

        # A finite original Cargo capture retains its actual serial runtime.
        # Its bytes have no manufactured COMMAND/NATIVE_EXIT frame.
        name=q.SERIAL_ROTATION_CAPTURE['test'];binary='/owned/plurx_cluster_check-deadbeefdeadbeef'
        command='$(CARGO) test --locked -p plurx-cluster-check transport_recovery --lib'
        argv=['cargo','test','--locked','--offline','-p','plurx-cluster-check','--lib',name,'--','--exact','--test-threads=1']
        raw='Running unittests src/lib.rs ('+binary+')\nrunning 1 test\ntest '+name+' ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;\n'
        environment=copy.deepcopy(fixture()['commands'][0]['environment']);environment['features']=[]
        environment['runtime'].update(test_threads='libtest-default',rust_min_stack=None)
        measured=copy.deepcopy(environment);measured['runtime']['test_threads']=1
        artifact={'reason':'compiler-artifact','executable':binary,'features':[],
                  'target':{'name':'plurx_cluster_check','kind':['lib']},'profile':environment['runtime']['profile']}
        compiler=json.dumps(artifact)+'\n';compiler_sha=hashlib.sha256(compiler.encode()).hexdigest()
        raw_sha=hashlib.sha256(raw.encode()).hexdigest()
        binding={'source_commit':CANDIDATE,'branch':'effort/dv-hdr-repair','source_archive_sha256':'d'*64,
                 'state':'PASS','source_clean_before':True,'source_clean_after':True,'unit_bodies_executed':4,
                 'rustc':q.RUSTC_VERSION,'platform':'linux-x86_64','commands':[{} for _ in range(6)],
                 'binaries':{'lib':{'path':binary,'sha256':'c'*64,'features':[],'profile':artifact['profile']}}}
        binding['commands'][1]={'index':2,'kind':'compile-only','native_exit':0,'log_sha256':compiler_sha,
                               'argv':['cargo','test','--locked','--offline','-p','plurx-cluster-check','--lib','--no-run','--message-format=json']}
        binding['commands'][5]={'index':6,'kind':'unit','argv':argv,'native_exit':0,'log_sha256':raw_sha,
                               'log_bytes':len(raw.encode()),'test_id':name,'binary_sha256_before':'c'*64,
                               'binary_sha256_after':'c'*64,'actual_features':[]}
        binding_text=json.dumps(binding);binding_sha=hashlib.sha256(binding_text.encode()).hexdigest()
        fp={'rustc':q.RUSTC_FINGERPRINT,'profile':q.TEST_PROFILE_FINGERPRINTS[0],
            'compile_kind':0,'rustflags':[],'features':'[]'}
        observation={'exit':0,'stderr':'','original_result_sha256':binding_sha,'stdout':json.dumps({
            'unit_bodies_executed':0,'binary_path':binary,'binary_sha256':'c'*64,'fingerprint':fp,
            'fingerprint_path':'/owned/.fingerprint/plurx-cluster-check-deadbeefdeadbeef/test-lib-plurx_cluster_check.json'})}
        observation_text=json.dumps(observation)
        pins={'source':CANDIDATE,'test':name,'log':raw_sha,'binding':binding_sha,'compiler':compiler_sha,
              'observation':hashlib.sha256(observation_text.encode()).hexdigest()}
        row={'sequence':1,'source_commit':CANDIDATE,'environment':measured,
             'origin':{'kind':'attested-local','identity':'original measured Cargo capture','command':shlex.join(argv),
                       'execution':{'mode':'original-serial-rotation','first_line':1,'binding':log(binding_text),
                                    'compiler':log(compiler),'observation':log(observation_text)}},
             'changes':{},'log':{'sha256_ref':raw_sha},'exit_code':0,
             'coverage':{'mode':'rust','first_line':1,'last_line':len(raw.splitlines()),'format':'rust','outcomes':{name:'pass'}}}
        item={'name':'transport:1','invocation':command,'environment':environment,'records':[row],'obligations':[],
              'inventory':{'source_commit':CANDIDATE,'ids':[name],'list_log':log(name+': test\n'),
                           'binary_sha256':'c'*64,'features':[]}}
        proof={'version':1,'source_commit':CANDIDATE,'commands':[item],'logs':{raw_sha:log(raw)}}
        with patch.object(q,'SERIAL_ROTATION_CAPTURE',pins),patch.object(q,'historical_canonical',return_value={'transport:1':command}):
            # bound_execution's default is intentionally resolved separately.
            original=q.original_serial_rotation
            with patch.object(q,'original_serial_rotation',side_effect=lambda r,i,t,s: original(r,i,t,lambda _: {'transport:1':command})):
                before=copy.deepcopy(proof)
                self.assertIn('transport',self.validate(proof,commands={'transport:1':command}))
                self.assertEqual(proof,before)
                mutations=[
                    lambda p:p['commands'][0]['records'][0]['environment']['runtime'].update(test_threads='libtest-default'),
                    lambda p:p['commands'][0]['records'][0]['environment']['runtime'].update(test_threads=2),
                    lambda p:p['commands'][0]['records'][0]['environment']['runtime'].update(rust_min_stack=8388608),
                    lambda p:p['commands'][0]['records'][0]['environment'].update(features=['hidden']),
                    lambda p:p['commands'][0]['records'][0].update(source_commit='a'*40),
                    lambda p:p['commands'][0]['records'][0].update(exit_code=101),
                    lambda p:p['commands'][0]['records'][0]['origin'].update(command=shlex.join([a for a in argv if a!='--offline'])),
                    lambda p:p['commands'][0]['records'][0]['origin']['execution'].update(first_line=2),
                    lambda p:p['commands'][0]['records'][0]['origin']['execution'].update(binding=log(binding_text+' ')),
                    lambda p:p['commands'][0]['records'][0]['origin']['execution'].update(compiler=log(compiler+' ')),
                    lambda p:p['commands'][0]['records'][0]['origin']['execution'].update(observation=log(observation_text+' ')),
                    lambda p:p['commands'][0]['records'][0]['coverage'].update(outcomes={name:'ignored'}),
                    lambda p:p['commands'][0]['records'][0]['coverage'].update(first_line=2),
                    lambda p:p['commands'][0]['records'][0]['coverage'].update(last_line=3),
                    lambda p:p['commands'][0]['records'][0]['coverage'].update(format='rust-serial'),
                ]
                for mutate in mutations:
                    altered=copy.deepcopy(proof);mutate(altered)
                    with self.subTest(mutation=mutate),self.assertRaises(receipts.ReceiptError):self.validate(altered,commands={'transport:1':command})
                for changed_raw in [raw+'test hidden ... ok\n',raw.replace(' ... ok',' ... FAILED'),raw.removesuffix('test result: ok. 1 passed; 0 failed; 0 ignored;\n')]:
                    altered=copy.deepcopy(proof);encoded=log(changed_raw);altered['logs'][encoded['sha256']]=encoded
                    altered['commands'][0]['records'][0]['log']={'sha256_ref':encoded['sha256']}
                    with self.assertRaises(receipts.ReceiptError):self.validate(altered,commands={'transport:1':command})

        # Missing-only default-scheduled execution still proves the full
        # implicit target footprint, including a same-stem zero-case binary.
        command='$(CARGO) test --locked -p plurx-cluster-check topology:: -- --nocapture'
        name='topology::a';argv=[binary,name,'--exact','--nocapture']
        raw='COMMAND '+json.dumps(argv)+'\nrunning 1 test\ntest '+name+' ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;\nNATIVE_EXIT 0\n'
        row=copy.deepcopy(fixture()['commands'][0]['records'][0]);row['environment']=copy.deepcopy(environment)
        row['origin']['command']=shlex.join(argv);witness=row['origin']['execution']
        witness.update(build_invocation='cargo test --locked -p plurx-cluster-check --no-run',features=[],
                       binary_path=binary,fingerprint_path='/owned/.fingerprint/plurx-cluster-check-deadbeefdeadbeef/test-lib-plurx_cluster_check.json',
                       fingerprint=fp,harness_environment={'RUST_TEST_THREADS':None})
        row['coverage']={'mode':'rust','first_line':2,'last_line':4,'format':'rust','outcomes':{name:'pass'}}
        encoded=log(raw);row['log']={'sha256_ref':encoded['sha256']}
        target={'name':'plurx_cluster_check','kind':['lib'],'binary_sha256':'c'*64,'features':[],'list_log':log(name+': test\n')}
        auxiliary={**target,'kind':['bin'],'list_log':log('0 tests, 0 benchmarks\n')}
        item={'name':'topology:5','invocation':command,'environment':copy.deepcopy(environment),'records':[row],
              'obligations':[],'inventory':{'source_commit':CANDIDATE,'ids':[name],'targets':[target,auxiliary]}}
        proof={'version':1,'source_commit':CANDIDATE,'commands':[item],'logs':{encoded['sha256']:encoded}}
        self.assertIn('topology',self.validate(proof,commands={'topology:5':command}))
        mutations=[
            lambda p:p['commands'][0]['records'][0]['origin']['execution'].update(fingerprint_path='/owned/.fingerprint/plurx-cluster-check-deadbeefdeadbeef/test-bin-plurx_cluster_check.json'),
            lambda p:p['commands'][0]['records'][0]['origin']['execution'].update(build_invocation='cargo test --locked -p plurx-cluster-check --lib --no-run'),
            lambda p:p['commands'][0]['inventory']['targets'][0].update(list_log=log('topology::other: test\n')),
            lambda p:p['commands'][0]['inventory']['targets'][1].update(list_log=log('topology::hidden: test\n')),
            lambda p:p['commands'][0]['inventory']['targets'].append(copy.deepcopy(target)),
            lambda p:p['commands'][0]['inventory']['targets'][0].update(features=['hidden']),
        ]
        for mutate in mutations:
            altered=copy.deepcopy(proof);mutate(altered)
            with self.subTest(mutation=mutate),self.assertRaises(receipts.ReceiptError):self.validate(altered,commands={'topology:5':command})

    def test_tampered_shared_log_and_unknown_outcome_refuse(self):
        proof=fixture();next(iter(proof['logs'].values()))['sha256']='0'*64
        with self.assertRaises(receipts.ReceiptError):self.validate(proof)
        proof=fixture();proof['commands'][0]['records'][0]['coverage']['outcomes']['a']='fail'
        with self.assertRaises(receipts.ReceiptError):self.validate(proof)

    def test_changed_input_cannot_reuse_an_invalidated_pass(self):
        with self.assertRaises(receipts.ReceiptError):self.validate(fixture(), invalid={'a'})

    def test_ambiguous_chronology_and_duplicate_commands_refuse(self):
        proof=fixture();proof['commands'][0]['records'].append(copy.deepcopy(proof['commands'][0]['records'][0]))
        with self.assertRaises(receipts.ReceiptError):self.validate(proof)
        proof=fixture();proof['commands'].append(copy.deepcopy(proof['commands'][0]))
        with self.assertRaises(receipts.ReceiptError):self.validate(proof)

    def test_original_unexplained_command_failure_cannot_be_cleared_by_reason(self):
        proof=fixture();proof['commands'][0]['records'][0]['exit_code']=101
        proof['commands'][0]['obligations']=[{'sequence':1,'source_commit':CANDIDATE,'invocation':COMMAND,
            'native_pass_count':2,'reason':'freeform repaired wrapper'}]
        with self.assertRaises(receipts.ReceiptError):self.validate(proof)

    def test_full_python_summary_uses_actual_frozen_discovery(self):
        record={'source_commit':CANDIDATE,'coverage':{'mode':'python-discovery','first_line':1,'last_line':3,'ids':['A.a','A.b']}}
        self.assertEqual(q.coverage(record,'Ran 2 tests in 0.2s\n\nOK','validation',lambda c,k:['A.a','A.b']),{'A.a':'pass','A.b':'pass'})
        with self.assertRaises(receipts.ReceiptError):q.coverage(record,'Ran 2 tests in 0.2s\n\nOK','validation',lambda c,k:['A.a'])
        with self.assertRaises(receipts.ReceiptError):q.coverage(record,'Ran 2 tests in 0.2s\n\nOK\nRan 2 tests in 0.3s\n\nOK','validation',lambda c,k:['A.a','A.b'])

    def test_jvm_whole_success_stays_opaque_and_requires_real_tasks(self):
        record={'coverage':{'mode':'jvm-whole-command','first_line':1,'last_line':3,'tasks':['testDebugUnitTest','lintDebug']}}
        raw='> Task :app:testDebugUnitTest\n> Task :app:lintDebug\nBUILD SUCCESSFUL in 1s'
        self.assertEqual(q.coverage(record,raw,'android_jvm'),{'whole-command':'pass'})
        with self.assertRaises(receipts.ReceiptError):q.coverage(record,raw.replace('testDebugUnitTest','testDebugUnitTest UP-TO-DATE'),'android_jvm')

    def test_wal_identity_retains_environment_target_features_and_ignored_policy(self):
        identity=q.rust_identity('RUST_MIN_STACK=8388608 '+COMMAND.split(' ',1)[1].replace('--test-threads=1','--exact --ignored --test-threads=1'))
        self.assertEqual(identity['cargo']['--test'],'store_contract')
        self.assertIn('--ignored',identity['harness'])
        with self.assertRaises(receipts.ReceiptError):q.rust_identity('$(CARGO) test --locked --lib --arbitrary')

    def test_every_changed_path_includes_the_adapter_and_workflow(self):
        record={'source_commit':'a'*40,'changes':{'.github/workflows/ci.yml':{'before':q.retention.digest(b'old'),'after':q.retention.digest(b'new'),'affected_ids':['a'],'reason':'changes current executor'}}}
        with patch.object(q.retention,'changed',return_value={'.github/workflows/ci.yml'}),patch.object(q.retention,'git_bytes',side_effect=lambda c,p:b'old' if c=='a'*40 else b'new'):
            self.assertEqual(q.changed_inputs(record,CANDIDATE),{'a'})
            record['changes']={}
            with self.assertRaises(receipts.ReceiptError):q.changed_inputs(record,CANDIDATE)

    def test_later_invalidated_failure_requires_a_later_applicable_pass(self):
        proof=fixture();item=proof['commands'][0]
        failed=copy.deepcopy(item['records'][0]);failed['sequence']=3;failed['source_commit']='a'*40
        item['records'].append(failed)
        with patch.object(q,'source_archive_digest',return_value='d'*64),patch.object(q,'test_profile',return_value=item['environment']['runtime']['profile']),patch.object(q,'bound_execution',return_value=''),patch.object(q,'changed_inputs',side_effect=[set(),set(),{'a'}]),patch.object(q,'coverage',side_effect=[{'a':'pass'},{'b':'pass'},{'a':'fail'}]):
            with self.assertRaises(receipts.ReceiptError):q.validate(proof,CANDIDATE,commands=lambda _: {'store_contract:1':COMMAND})

    def test_retained_store_refuses_accelerated_and_shadow_before_jobs(self):
        for mode in ['accelerated', 'shadow', 'unknown']:
            with self.assertRaises(receipts.ReceiptError): q.require_store_mode({'store_contract':{}},mode)
        q.require_store_mode({'store_contract':{}},'legacy')
        q.require_store_mode({},'shadow')

    def test_owned_command_timeout_and_output_limit_refuse(self):
        for command,timeout,limit in [([sys.executable,'-c','import time;time.sleep(5)'],0.05,1024),
                                       ([sys.executable,'-c','print("x"*65536)'],5,1024)]:
            with self.assertRaises(receipts.ReceiptError):q.owned_output(command,timeout=timeout,limit=limit)

    def test_local_hash_malformed_boundary_and_target_mismatch_refuse(self):
        for change in [lambda w:w.update(binary_sha256_after='e'*64),
                       lambda w:w.update(first_line=2),
                       lambda w:w.update(build_invocation=w['build_invocation'].replace('--test store_contract','--test different'))]:
            proof=fixture();change(proof['commands'][0]['records'][0]['origin']['execution'])
            with self.assertRaises(receipts.ReceiptError):self.validate(proof)

    def test_complete_block_cannot_crop_a_failed_outcome(self):
        proof=fixture();row=proof['commands'][0]['records'][0]
        original=q.command_log(proof,row);raw=log(original.replace('NATIVE_EXIT 0','test hidden ... FAILED\nNATIVE_EXIT 0'))
        proof['logs'][raw['sha256']]=raw;row['log']={'sha256_ref':raw['sha256']}
        with self.assertRaises(receipts.ReceiptError):self.validate(proof)

    def test_pinned_absolute_executor_is_narrow_and_command_semantics_stay_bound(self):
        absolute='/home/runner/.rustup/toolchains/1.97.1-x86_64-unknown-linux-gnu/bin/cargo'
        actual=q.normalized_cargo(COMMAND.replace('$(CARGO)',absolute))
        q.same_target(actual,q.rust_identity(COMMAND))
        for other in ['/tmp/cargo','/home/runner/.rustup/toolchains/stable/bin/cargo']:
            with self.assertRaises(receipts.ReceiptError):q.normalized_cargo(COMMAND.replace('$(CARGO)',other))
        for change in ['--test different','--features different']:
            altered=COMMAND.replace('--test store_contract',change) if change.startswith('--test') else COMMAND.replace('--features cluster-read-cost-validation,hiqlite-contract-tests',change)
            with self.assertRaises(receipts.ReceiptError):q.same_target(q.rust_identity(COMMAND),q.rust_identity(altered))

    def test_generic_failure_reason_and_ambiguous_count_diagnostics_refuse(self):
        command=COMMAND.replace('RUST_MIN_STACK=8388608','PLURX_EXPECT_TEST_COUNT=2 RUST_MIN_STACK=8388608')
        old=command.replace('PLURX_EXPECT_TEST_COUNT=2','PLURX_EXPECT_TEST_COUNT=1').replace('$(CARGO)','scripts/require-test-count cargo')
        item={'invocation':command,'obligations':[{'sequence':1,'category':'stale-count-wrapper'}]}
        record={'sequence':1,'exit_code':1,'source_commit':CANDIDATE,'origin':{'command':old},'coverage':{'outcomes':{'a':'pass','b':'pass'}}}
        terminal='test result: ok. 2 passed; 0 failed; 0 ignored;\nexpected 1 matching Rust test(s), but 2 passed\n'
        for body in [terminal+terminal,terminal+'fatal: unexplained failure\n',terminal.replace('expected 1','expected 3')]:
            with self.assertRaises(receipts.ReceiptError):q.completion_obligations(item,[record],{'a':'pass','b':'pass'},{1:body})
        item['obligations'][0]['category']='arbitrary-fixed-command'
        with self.assertRaises(receipts.ReceiptError):q.completion_obligations(item,[record],{'a':'pass','b':'pass'},{1:terminal})

    def test_current_wrapper_count_minimum_and_required_name_predicates_are_real(self):
        for prefix in ['PLURX_EXPECT_TEST_COUNT=3','PLURX_EXPECT_TEST_COUNT_AT_LEAST=3','PLURX_EXPECT_TEST_NAMES=missing']:
            item={'invocation':prefix+' '+COMMAND,'obligations':[]}
            with self.assertRaises(receipts.ReceiptError):q.completion_obligations(item,[],{'a':'pass','b':'pass'},{})

    def test_implicit_target_cannot_hide_a_matching_case_in_an_auxiliary_binary(self):
        identity=q.rust_identity('$(CARGO) test --locked -p plurx-cluster-check topology:: -- --nocapture')
        target={'name':'plurx_cluster_check','kind':['lib'],'binary_sha256':'c'*64,'features':[],'list_log':log('topology::a: test\n')}
        proof={'source_commit':CANDIDATE,'ids':['topology::a'],'targets':[target]}
        self.assertEqual(q.target_inventory(proof,CANDIDATE,identity),['topology::a'])
        auxiliary=copy.deepcopy(target);auxiliary.update(name='harness',kind=['test'],list_log=log('topology::hidden: test\n'))
        proof['targets'].append(auxiliary)
        with self.assertRaises(receipts.ReceiptError):q.target_inventory(proof,CANDIDATE,identity)

    def test_cancellation_during_retirement_does_not_skip_wait_or_restoration(self):
        import os,signal
        from unittest.mock import Mock
        read,write=os.pipe();os.write(write,b'over limit');os.close(write)
        process=Mock(pid=123,stdout=os.fdopen(read,'rb'))
        before={signum:signal.getsignal(signum) for signum in (signal.SIGTERM,signal.SIGINT)}
        def retire(**_):
            handler=signal.getsignal(signal.SIGTERM);handler(signal.SIGTERM,None);handler(signal.SIGTERM,None)
            return -signal.SIGKILL
        process.wait.side_effect=retire
        with patch.object(q.subprocess,'Popen',return_value=process),patch.object(q.os,'killpg') as kill:
            with self.assertRaises(receipts.ReceiptError):q.owned_output(['cargo'],timeout=1,limit=1)
        kill.assert_called_once_with(123,signal.SIGKILL);process.wait.assert_called_once_with(timeout=10)
        self.assertTrue(process.stdout.closed)
        self.assertEqual(before,{signum:signal.getsignal(signum) for signum in before})

    def test_successful_child_cancelled_during_retirement_does_not_return_success(self):
        import os,signal
        from unittest.mock import Mock
        read,write=os.pipe();os.close(write)
        process=Mock(pid=123,stdout=os.fdopen(read,'rb'),returncode=0)
        process.poll.return_value=0
        before={signum:signal.getsignal(signum) for signum in (signal.SIGTERM,signal.SIGINT)}
        def retire(**_):
            signal.getsignal(signal.SIGTERM)(signal.SIGTERM,None)
            return 0
        process.wait.side_effect=retire
        with patch.object(q.subprocess,'Popen',return_value=process),patch.object(q.os,'killpg'):
            with self.assertRaisesRegex(receipts.ReceiptError,'cancelled'):
                q.owned_output(['cargo'],timeout=1,limit=1024)
        process.wait.assert_called_once_with(timeout=10)
        self.assertTrue(process.stdout.closed)
        self.assertEqual(before,{signum:signal.getsignal(signum) for signum in before})

    def test_actual_wrapper_failure_cannot_be_labelled_exit_zero(self):
        old='PLURX_EXPECT_TEST_COUNT=1 '+COMMAND.replace('$(CARGO)','scripts/require-test-count cargo')
        body='test a ... ok\ntest b ... ok\ntest result: ok. 2 passed; 0 failed; 0 ignored;\nexpected 1 matching Rust test(s), but 2 passed\n'
        with self.assertRaises(receipts.ReceiptError):q.require_native_terminals(body,{'a':'pass','b':'pass'},0,old)
        body=body.split('expected 1')[0]
        with self.assertRaises(receipts.ReceiptError):q.require_native_terminals(body,{'a':'pass','b':'pass'},0,old)

    def test_positive_native_rows_require_complete_target_terminal(self):
        body='test a ... ok\n'
        with self.assertRaises(receipts.ReceiptError):q.require_native_terminals(body,{'a':'pass'},0,COMMAND.replace('$(CARGO)','cargo'))

    def test_current_fingerprint_refuses_hidden_compiler_target_or_flags(self):
        import tempfile,json
        with tempfile.TemporaryDirectory() as temporary:
            root=q.Path(temporary)/'debug';binary=root/'deps'/'store_contract-deadbeef'
            fingerprint=root/'.fingerprint'/'plurx-core-deadbeef'/'test-integration-test-store_contract.json'
            fingerprint.parent.mkdir(parents=True)
            artifact={'executable':str(binary),'features':[]}
            base={'rustc':q.RUSTC_FINGERPRINT,'profile':q.TEST_PROFILE_FINGERPRINTS[0],
                  'compile_kind':0,'rustflags':[],'features':'[]'}
            profile=fixture()['commands'][0]['environment']['runtime']['profile']
            fingerprint.write_text(json.dumps(base));q.require_current_fingerprint(artifact,profile)
            for key,value in [('rustc',0),('profile',0),('compile_kind',1),('rustflags',['--cfg','hidden'])]:
                fingerprint.write_text(json.dumps({**base,key:value}))
                with self.assertRaises(receipts.ReceiptError):q.require_current_fingerprint(artifact,profile)

    def test_semantic_cargo_environment_overrides_refuse(self):
        q.require_unmodified_cargo_environment({'CARGO_TARGET_DIR':'/owned/target','CARGO_BUILD_JOBS':'1'})
        for key in ['RUSTFLAGS','CARGO_ENCODED_RUSTFLAGS','CARGO_BUILD_TARGET','RUSTC',
                    'RUSTC_WRAPPER','RUSTC_WORKSPACE_WRAPPER','CARGO_PROFILE_TEST_DEBUG',
                    'CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS']:
            with self.assertRaises(receipts.ReceiptError):q.require_unmodified_cargo_environment({key:'override'})

    def test_rust_environment_unknown_platform_profile_or_runtime_extra_refuse(self):
        for mutate in [lambda env:env.update(platform='unknown'),
                       lambda env:env['runtime'].update(unreviewed_flag=True),
                       lambda env:env['runtime'].update(target='aarch64-apple-darwin'),
                       lambda env:env['runtime']['profile'].update(debuginfo=2)]:
            proof=fixture();mutate(proof['commands'][0]['environment'])
            with self.assertRaises(receipts.ReceiptError):self.validate(proof)

    def test_same_suffix_wrong_native_target_or_fingerprint_refuses(self):
        for key,value in [('binary_path','/owned/different-deadbeef'),
                          ('fingerprint_path','/owned/.fingerprint/plurx-core-deadbeef/test-integration-test-other.json'),
                          ('fingerprint_path','/owned/.fingerprint/other-package-deadbeef/test-integration-test-store_contract.json')]:
            proof=fixture();record=proof['commands'][0]['records'][0]
            record['origin']['execution'][key]=value
            if key=='binary_path':
                import json
                raw=q.command_log(proof,record).replace('/owned/store_contract-deadbeef',value)
                bound=log(raw);proof['logs'][bound['sha256']]=bound;record['log']['sha256_ref']=bound['sha256']
                argv=json.loads(raw.splitlines()[0].removeprefix('COMMAND '));record['origin']['command']=shlex.join(argv)
            with self.assertRaises(receipts.ReceiptError):self.validate(proof)

    def test_original_conditional_rust_jobs_require_the_unretained_dispatch(self):
        source = q.ORIGINAL_RUST_6713_SOURCE
        inputs = {'promotion_pr': '1399', 'promotion_head_sha': source,
                  'promotion_base_sha': '8c654d37b5ee3f1418fa3393662c671a6555455e'}
        for kind, (job_id, task_id, status) in q.ORIGINAL_RUST_6713_JOBS.items():
            job = {'id': job_id, 'task_id': task_id, 'status': status}
            q.require_original_conditional_rust_dispatch(source, inputs, 6713, job, kind)
            with self.subTest(kind=kind), self.assertRaises(receipts.ReceiptError):
                q.require_original_conditional_rust_dispatch(
                    source, {**inputs, 'retained_units_sha256': 'a' * 64}, 6713, job, kind)
            with self.assertRaises(receipts.ReceiptError):
                q.require_original_conditional_rust_dispatch(
                    source, inputs, 6713, {**job, 'task_id': 1}, kind)

    def test_archived_store_requires_the_reviewed_source_and_exact_executor_manifest(self):
        from validation import store_native_capture as captures
        record = fixture()['commands'][0]['records'][0]
        item = {'name': 'store_contract:1'}
        source = captures.FIRST_SOURCE
        record['source_commit'] = source
        record['origin']['execution'] = {
            'mode': 'archived-store-native', 'first_line': 1, 'capture': captures.CAPTURES[source],
        }
        replacement = log('{"different":"executor"}')
        with self.assertRaisesRegex(receipts.ReceiptError, 'manifest changed'):
            q.bound_execution(record, item, 'COMMAND []', proof={'logs': {
                captures.CAPTURES[source]: replacement,
            }})
        record['source_commit'] = CANDIDATE
        with self.assertRaisesRegex(receipts.ReceiptError, 'Unknown archived Store'):
            q.bound_execution(record, item, 'COMMAND []', proof={'logs': {}})

    def test_native_argv_must_be_the_preserved_fingerprint_binary(self):
        for key,value in [('binary_path','/different/store_contract-deadbeef'),('fingerprint_path','/owned/.fingerprint/plurx-core-ffffffff/test-integration-test-store_contract.json')]:
            proof=fixture();proof['commands'][0]['records'][0]['origin']['execution'][key]=value
            with self.assertRaises(receipts.ReceiptError):self.validate(proof)


class NativeTopologyWorkflowTailCase(unittest.TestCase):
    def test_native_topology_tail_requires_reviewed_workflow_and_stays_outside_unit_coverage(self):
        record = {'source_commit': 'a' * 40, 'origin': {'kind': 'authenticated-ci'}}
        recipe = ['$(CARGO) test --locked -p plurx-cluster-check final --lib -- --exact']
        with patch.object(q.retention, 'git_bytes', return_value=b'cluster-harness-unit-check: ## reviewed\n'), patch.object(q, 'make_commands', side_effect=lambda text, target: list(recipe) if target == 'cluster-harness-unit-check' else ['$(CARGO) run --locked -p plurx-cluster-check -- check']), patch.object(q, 'historical_command', return_value=True):
            actual = q.historical_recipe(record, 'topology')
            self.assertEqual(actual[:-1], recipe)
            self.assertEqual(actual[-1], '$(CARGO) run --locked -p plurx-cluster-check -- check')
        with patch.object(q.retention, 'git_bytes', return_value=b'cluster-harness-unit-check: ## unknown\n'), patch.object(q, 'make_commands', return_value=list(recipe)), patch.object(q, 'historical_command', return_value=False):
            with self.assertRaises(receipts.ReceiptError):
                q.historical_recipe(record, 'topology')
        record['origin']['kind'] = 'attested-local'
        with patch.object(q.retention, 'git_bytes', return_value=b'cluster-harness-unit-check: ## local\n'), patch.object(q, 'make_commands', return_value=list(recipe)), patch.object(q, 'historical_command', side_effect=AssertionError('local invocation has no workflow tail')):
            self.assertEqual(q.historical_recipe(record, 'topology'), recipe)


class HistoricalRetentionExecutorCase(unittest.TestCase):
    """The real pre-retention dispatch used conditional jobs but no evidence input."""

    SOURCE = '5ca3abcb0259b401b7da3716c41f6026e2b95415'

    def workflow(self):
        raw = q.retention.git_bytes(self.SOURCE, '.github/workflows/ci.yml')
        self.assertIsNotNone(raw, 'historical workflow source must be available')
        return raw.decode()

    def test_historical_promotion_scope_accepts_pinned_image_bash_default(self):
        sources = (
            '2d743ba9314a1838143fe15834e51a192c603e3d',
            '0436a4c5deab82cbabec5f3a1d39d7c5354646fd',
            'c9c4badb71f0ce5d384842d1b70b806e5f316f16',
        )
        base = 'a' * 40
        api = Mock()
        api.pages.return_value = [
            {'name': 'validation scope', 'status': 'success', 'attempt': 1, 'run_id': 42, 'repo_id': 1},
        ]
        for source in sources:
            with self.subTest(source=source):
                raw = q.retention.git_bytes(source, '.github/workflows/ci.yml')
                self.assertIsNotNone(raw, 'historical pinned-image workflow must be available')
                workflow = raw.decode()
                run = {'event_payload': json.dumps({'inputs': {
                    'promotion_pr': '1660', 'promotion_head_sha': source, 'promotion_base_sha': base,
                }})}
                with patch.object(q.subprocess, 'run', return_value=Mock(returncode=0)), \
                        patch.object(q.retention, 'git_bytes', return_value=b'qualification implementation'):
                    self.assertEqual(q.authenticate_scope(api, 42, run, workflow, {}, source, 1), base)
                    for altered in (
                        workflow.replace('        shell: bash', '        shell: sh', 1),
                        workflow.replace('        shell: bash', '        shell: bash\n        working-directory: elsewhere', 1),
                    ):
                        with self.assertRaises(receipts.ReceiptError):
                            q.authenticate_scope(api, 42, run, altered, {}, source, 1)

    def test_historical_promotion_scope_accepts_an_unused_predecessor_input(self):
        source = '5843e64033d2d1eb1b490341fe442ccc8a59c866'
        workflow = q.retention.git_bytes(source, '.github/workflows/ci.yml').decode()
        predecessor = '          PLURX_PREDECESSOR_RUN: ${{ inputs.predecessor_run }}\n'
        base = '37d85e72d2f8ba71a4fdff2f7bb1c1cec067525f'
        api = Mock()
        api.pages.return_value = [
            {'name': 'validation scope', 'status': 'success', 'attempt': 1, 'run_id': 42, 'repo_id': 1},
        ]
        inputs = {'promotion_pr': '2011', 'promotion_head_sha': source, 'promotion_base_sha': base}

        def run(**extra):
            return {'event_payload': json.dumps({'inputs': {**inputs, **extra}})}

        self.assertEqual(q.authenticate_scope(api, 42, run(), workflow, {}, source, 1), base)
        self.assertEqual(q.authenticate_scope(api, 42, run(predecessor_run=''), workflow, {}, source, 1), base)
        for invalid_run, invalid_workflow in (
            (run(predecessor_run='8816'), workflow),
            (run(predecessor_run=None), workflow),
            (run(), workflow.replace(predecessor, '', 1)),
            (run(), workflow.replace(predecessor, predecessor * 2, 1)),
            (run(), workflow.replace(" || inputs.predecessor_run != ''", '', 1)),
            (run(), workflow.replace('        shell: bash', '        shell: sh', 1)),
        ):
            with self.subTest(run=invalid_run, same_workflow=invalid_workflow == workflow):
                with self.assertRaises(receipts.ReceiptError):
                    q.authenticate_scope(api, 42, invalid_run, invalid_workflow, {}, source, 1)

    def test_actual_conditional_rust_executors_keep_the_make_branch_available(self):
        workflow = self.workflow()
        for kind in ('store_contract', 'wal', 'topology', 'transport'):
            with self.subTest(kind=kind):
                self.assertTrue(q.retention_enabled_rust_executor(workflow, kind))
                self.assertTrue(q.historical_command(workflow, kind))
                q.require_unretained_historical_event(workflow, kind, {})

    def test_changed_conditional_commands_or_environment_refuse(self):
        workflow = self.workflow()
        changed = (
            ('store_contract', 'make cluster-store-check 2>&1 | tee',
             'make cluster-store-check --quick 2>&1 | tee'),
            ('wal', 'RETAIN_WAL_UNITS: ${{ needs.scope.outputs.retain_wal_units }}',
             'RETAIN_WAL_UNITS: true'),
            ('topology', 'make cluster-harness-nonunit-check',
             'make cluster-harness-check'),
            ('transport', 'test "$(uname -s)" = Linux',
             'test "$(uname -s)" = Darwin'),
        )
        for kind, before, after in changed:
            with self.subTest(kind=kind):
                self.assertIn(before, workflow)
                altered = workflow.replace(before, after, 1)
                try:
                    self.assertFalse(q.historical_command(altered, kind))
                except receipts.ReceiptError:
                    pass  # An exact step with forged env must fail closed.

    def test_workspace_wal_scratch_keeps_the_exact_conditional_executor(self):
        workflow = mirror_guard.read_file('.forgejo/workflows/ci.yml')
        self.assertTrue(q.retention_enabled_rust_executor(workflow, 'wal'))
        self.assertTrue(q.historical_command(workflow, 'wal'))
        for original, altered in (
            ('export TMPDIR="$wal_scratch"', 'export TMPDIR="$RUNNER_TEMP"'),
            ('rm -rf --one-file-system -- "$wal_scratch"',
             'rm -rf --one-file-system -- "$GITHUB_WORKSPACE"'),
        ):
            self.assertEqual(workflow.count(original), 1)
            with self.assertRaisesRegex(receipts.ReceiptError, 'changes execution context'):
                q.retention_enabled_rust_executor(workflow.replace(original, altered, 1), 'wal')

    def test_alternate_step_keys_and_env_merges_refuse(self):
        workflow = self.workflow()
        original = ('          RETAIN_STORE_UNITS: '
                    '${{ needs.scope.outputs.retain_store_contract_units }}')
        for replacement in (
            '          "RETAIN_STORE_UNITS": ${{ needs.scope.outputs.retain_store_contract_units }}',
            original + '\n          EXTRA: true',
            original + '\n          <<: *override',
            original + '\n          RETAIN_STORE_UNITS: true',
        ):
            with self.subTest(replacement=replacement):
                altered = workflow.replace(original, replacement, 1)
                self.assertNotEqual(altered, workflow)
                try:
                    self.assertFalse(q.historical_command(altered, 'store_contract'))
                except receipts.ReceiptError:
                    pass

    def test_quoted_duplicate_scope_output_refuses(self):
        workflow = self.workflow()
        original = ('      retain_store_contract_units: '
                    '${{ steps.retention.outputs.retain_store_contract_units }}')
        altered = workflow.replace(original, original + '\n      "retain_store_contract_units": true', 1)
        self.assertNotEqual(altered, workflow)
        with self.assertRaises(receipts.ReceiptError):
            q.require_unretained_historical_event(altered, 'store_contract', {})

    def test_retention_inputs_and_scope_rebinding_refuse_old_full_execution(self):
        workflow = self.workflow()
        for kind in ('store_contract', 'wal', 'topology', 'transport'):
            with self.subTest(kind=kind):
                with self.assertRaises(receipts.ReceiptError):
                    q.require_unretained_historical_event(workflow, kind,
                        {'retained_units_sha256': 'a' * 64})
                altered = workflow.replace(
                    "if: inputs.retained_units_sha256 != '' || inputs.retained_units_attachment_id != '' || inputs.retained_units_attachment_uuid != ''",
                    "if: inputs.retained_units_sha256 == '' || inputs.retained_units_attachment_id != '' || inputs.retained_units_attachment_uuid != ''", 1)
                self.assertNotEqual(altered, workflow)
                with self.assertRaises(receipts.ReceiptError):
                    q.require_unretained_historical_event(altered, kind, {})
