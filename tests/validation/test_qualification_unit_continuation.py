"""Refusal controls for complete command-scoped unit evidence."""
import base64
import copy
import hashlib
import json
import unittest
from unittest.mock import Mock, patch
from validation import qualification_unit_continuation as q
from validation import python_unit_receipts as receipts

CANDIDATE = 'b' * 40
COMMAND = 'RUST_MIN_STACK=8388608 $(CARGO) test --locked -p plurx-core --features cluster-read-cost-validation,hiqlite-contract-tests --test store_contract -- --test-threads=1'


def log(text):
    raw = text.encode()
    return {'base64': base64.b64encode(raw).decode(), 'sha256': hashlib.sha256(raw).hexdigest()}


class CompleteCommandUnitCase(unittest.TestCase):
    def test_authenticated_identity_numbers_are_typed_and_bounded(self):
        self.assertEqual(q.authenticated_ids('run:4954/job:49310'),(4954,49310))
        for identity in ['run:0/job:1','run:01/job:2','run:1/job:0','run:'+'9'*20+'/job:1',
                         'run:1/job:2/extra','run:one/job:two',1,None]:
            with self.assertRaises(receipts.ReceiptError):q.authenticated_ids(identity)

    def test_wal_identity_retains_environment_target_features_and_ignored_policy(self):
        identity=q.rust_identity('RUST_MIN_STACK=8388608 '+COMMAND.split(' ',1)[1].replace('--test-threads=1','--exact --ignored --test-threads=1'))
        self.assertEqual(identity['cargo']['--test'],'store_contract')
        self.assertIn('--ignored',identity['harness'])
        with self.assertRaises(receipts.ReceiptError):q.rust_identity('$(CARGO) test --locked --lib --arbitrary')

    def test_shared_applicability_manifest_binds_exact_source_and_candidate(self):
        record={'source_commit':CANDIDATE}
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
        proof={'version':2,'source_commit':CANDIDATE,
            'logs':{row['sha256']:row for row in [dictionary_blob,manifest_blob]},
            'commands':[{'name':'validation','records':[
                {'source_commit':'a'*40,'changes':{'sha256_ref':manifest_blob['sha256']}}]}]}
        original=copy.deepcopy(proof)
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
        with self.assertRaises(receipts.ReceiptError):
            q.expanded_commands(proof,CANDIDATE)

    def test_pinned_absolute_cargo_is_narrow(self):
        absolute = '/home/runner/.rustup/toolchains/1.97.1-x86_64-unknown-linux-gnu/bin/cargo'
        self.assertEqual(q.normalized_cargo(COMMAND.replace('$(CARGO)', absolute)), q.rust_identity(COMMAND))
        for other in ('/tmp/cargo', '/home/runner/.rustup/toolchains/stable/bin/cargo'):
            with self.assertRaises(receipts.ReceiptError):
                q.normalized_cargo(COMMAND.replace('$(CARGO)', other))

    def test_every_changed_path_includes_the_adapter_and_workflow(self):
        record={'source_commit':'a'*40,'changes':{'.github/workflows/ci.yml':{'before':q.retention.digest(b'old'),'after':q.retention.digest(b'new'),'affected_ids':['a'],'reason':'changes current executor'}}}
        with patch.object(q.retention,'changed',return_value={'.github/workflows/ci.yml'}),patch.object(q.retention,'git_bytes',side_effect=lambda c,p:b'old' if c=='a'*40 else b'new'):
            self.assertEqual(q.changed_inputs(record,CANDIDATE),{'a'})
            record['changes']={}
            with self.assertRaises(receipts.ReceiptError):q.changed_inputs(record,CANDIDATE)

    def test_actual_wrapper_failure_cannot_be_labelled_exit_zero(self):
        old='PLURX_EXPECT_TEST_COUNT=1 '+COMMAND.replace('$(CARGO)','scripts/require-test-count cargo')
        body='test a ... ok\ntest b ... ok\ntest result: ok. 2 passed; 0 failed; 0 ignored;\nexpected 1 matching Rust test(s), but 2 passed\n'
        with self.assertRaises(receipts.ReceiptError):q.require_native_terminals(body,{'a':'pass','b':'pass'},0,old)
        body=body.split('expected 1')[0]
        with self.assertRaises(receipts.ReceiptError):q.require_native_terminals(body,{'a':'pass','b':'pass'},0,old)

    def test_positive_native_rows_require_complete_target_terminal(self):
        body='test a ... ok\n'
        with self.assertRaises(receipts.ReceiptError):q.require_native_terminals(body,{'a':'pass'},0,COMMAND.replace('$(CARGO)','cargo'))

    def test_semantic_cargo_environment_overrides_refuse(self):
        q.require_unmodified_cargo_environment({'CARGO_TARGET_DIR':'/owned/target','CARGO_BUILD_JOBS':'1'})
        for key in ['RUSTFLAGS','CARGO_ENCODED_RUSTFLAGS','CARGO_BUILD_TARGET','RUSTC',
                    'RUSTC_WRAPPER','RUSTC_WORKSPACE_WRAPPER','CARGO_PROFILE_TEST_DEBUG',
                    'CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS']:
            with self.assertRaises(receipts.ReceiptError):q.require_unmodified_cargo_environment({key:'override'})

    def test_retired_rust_command_units_refuse_at_every_entry(self):
        blob = log('actual output')
        for name in ('store_contract:1', 'wal:1', 'topology:1', 'transport:1'):
            for protocol in ({}, {'protocol': 'source-cohort-v1'}):
                item = {'name': name, 'invocation': COMMAND, 'records': [], **protocol}
                proof = {'version': 1, 'source_commit': CANDIDATE, 'commands': [item],
                         'logs': {blob['sha256']: blob}}
                with self.subTest(name=name, protocol=protocol):
                    for entry in (lambda: q.expanded_commands(proof, CANDIDATE),
                                  lambda: q.authenticate(Mock(), proof, {}, 1),
                                  lambda: q.validate(proof, CANDIDATE)):
                        with self.assertRaises(receipts.ReceiptError):
                            entry()

    def test_only_a_source_cohort_can_adopt_a_command_unit_once(self):
        blob = log('actual output')
        item = {'name': 'validation', 'invocation': q.COMMANDS['validation'], 'protocol': 'source-cohort-v1'}

        def run(*items, existing=()):
            proof = {'version': 1, 'source_commit': CANDIDATE, 'commands': list(items),
                     'logs': {blob['sha256']: blob}}
            with patch('validation.nonrust_unit_cohort.validate', return_value={'mode': 'cohort'}):
                return q.validate(proof, CANDIDATE, existing=existing)

        self.assertEqual(run(item), {'validation': {'mode': 'cohort'}})
        jvm = {**item, 'name': 'android_jvm', 'invocation': q.COMMANDS['android_jvm']}
        self.assertEqual(set(run(item, jvm)), {'validation', 'android_jvm'})
        for refused, existing in (((), ()), ((item, item), ()), ((jvm,), ('android_jvm',)),
                                  (({**item, 'protocol': 'cargo-command'},), ()),
                                  (({**item, 'invocation': 'make other'},), ())):
            with self.subTest(refused=refused), self.assertRaises(receipts.ReceiptError):
                run(*refused, existing=existing)

    def test_make_commands_reads_one_complete_unambiguous_recipe(self):
        recipe = ('check: ## Run the checks\n\t# a comment\n\tcargo test --locked \\\n\t  -- --exact\n'
                  '\tcargo test --lib\n.PHONY: other\nother: ## Another\n\techo other\n')
        self.assertEqual(q.make_commands(recipe, 'check'),
                         ['cargo test --locked -- --exact', 'cargo test --lib'])
        for refused in (recipe.replace('check: ##', 'check: #'), recipe + recipe,
                        recipe.replace('--lib\n', '--lib \\\n'),
                        recipe.replace('\tcargo test --lib\n', '\tcargo test --locked -- --exact\n'),
                        'check: ## Empty\n.PHONY: other\n'):
            with self.subTest(refused=refused), self.assertRaises(receipts.ReceiptError):
                q.make_commands(refused, 'check')

    def test_historical_command_needs_the_exact_unmodified_step(self):
        checkout = ('      - uses: https://data.forgejo.org/actions/checkout@'
                    '11d5960a326750d5838078e36cf38b85af677262 # v4\n'
                    '        with:\n          persist-credentials: false\n')
        workflow = ('jobs:\n  preflight:\n    steps:\n' + checkout
                    + '      - name: Operations\n        run: make operations-check\n')
        self.assertTrue(q.historical_command(workflow, 'operations'))
        for before, after in (('make operations-check', 'make operations-check --quick'),
                              ('        run:', '        env:\n          EXTRA: true\n        run:'),
                              ('        run:', '        shell: sh\n        run:'),
                              ('        run:', '        working-directory: elsewhere\n        run:')):
            with self.subTest(after=after):
                self.assertFalse(q.historical_command(workflow.replace(before, after, 1), 'operations'))
        for altered in (workflow.replace(checkout, '', 1),
                        workflow.replace('persist-credentials: false', 'persist-credentials: false\n          ref: main', 1)):
            with self.assertRaises(receipts.ReceiptError):
                q.historical_command(altered, 'operations')


class HistoricalPromotionScopeCase(unittest.TestCase):
    """A pinned scope header authorizes only the binding it was reviewed with."""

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
