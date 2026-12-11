"""Real native process crashes and legacy metadata interoperability; no app cutover."""
import hashlib
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import unittest

from native_transaction_guard import require_recovered_sessions

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_FORK_LEDGER_DRIVER')
MARKER = 'provider-fork-transaction.json'
LEDGER = 'abandoned-fork-threads.json'
CUSTOM = {'binding': 'a' * 64, 'credential_id': 'archived-original-credential'}
NORMAL = {'binding': None, 'credential_id': None}


@unittest.skipUnless(DRIVER, 'native fork ledger harness not built')
class NativeForkLedgerTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='native-fork-ledger-')
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.admin = self.root / 'admin'
        self.admin.mkdir(mode=0o700)

    def binding_path(self, thread='child'):
        return self.admin / 'codex-provider' / ('thread-' + hashlib.sha256(thread.encode()).hexdigest() + '.json')

    def call(self, op='status', **params):
        result = subprocess.run([DRIVER], input=json.dumps({'state': str(self.root), 'op': op, **params}) + '\n',
                                text=True, capture_output=True, timeout=10, env={'PATH': '/nonexistent'})
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def crash(self, stage, op='create', **params):
        process = subprocess.Popen([DRIVER], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   text=True, env={'PATH': '/nonexistent'})
        try:
            process.stdin.write(json.dumps({'state': str(self.root), 'op': op, 'pause': stage,
                                            'thread': 'child', 'binding': CUSTOM, **params}) + '\n')
            process.stdin.flush()
            self.assertTrue(select.select([process.stdout], [], [], 10)[0], 'checkpoint not reached')
            self.assertEqual(json.loads(process.stdout.readline()), {'stage': stage})
            process.kill()
            process.wait(timeout=5)
        finally:
            if process.poll() is None:
                process.kill()
            process.communicate(timeout=5)

    def write(self, path, value):
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        path.write_text(json.dumps(value))
        path.chmod(0o600)

    def test_sigkill_each_prepare_boundary_rolls_forward_binding_before_reference(self):
        for stage in ('Intent', 'Binding', 'Ledger', 'Retired'):
            with self.subTest(stage=stage):
                self.crash(stage)
                if stage != 'Retired':
                    with self.assertRaisesRegex(RuntimeError, 'provider fork transaction'):
                        require_recovered_sessions(self.root / 'sessions.json')
                if stage in ('Ledger', 'Retired'):
                    self.assertEqual(json.loads(self.binding_path().read_text()), CUSTOM)
                self.assertEqual(self.call()['pending'], ['child'])
                self.assertEqual(json.loads(self.binding_path().read_text()), CUSTOM)
                self.assertEqual(json.loads((self.admin / LEDGER).read_text()), {'thread_ids': ['child']})
                self.assertFalse((self.admin / MARKER).exists())
                require_recovered_sessions(self.root / 'sessions.json', sync_absence=True)
                self.assertTrue(self.call('resolve', thread='child', binding=CUSTOM)['result'])
                self.binding_path().unlink()

    def test_resolve_crashes_never_remove_provider_binding_or_other_orphans(self):
        self.write(self.admin / LEDGER, {'thread_ids': ['unrelated'], 'future': {'v': 2**100}})
        for stage in ('Intent', 'Ledger', 'Retired'):
            with self.subTest(stage=stage):
                self.binding_path().unlink(missing_ok=True)
                self.assertTrue(self.call('create', thread='child', binding=CUSTOM)['result'])
                binding_before = self.binding_path().read_bytes()
                self.crash(stage, op='resolve')
                self.assertEqual(self.call()['pending'], ['unrelated'])
                self.assertEqual(self.binding_path().read_bytes(), binding_before)
                self.assertEqual(json.loads((self.admin / LEDGER).read_text())['future'], {'v': 2**100})

    def test_conflicting_recovery_preserves_both_the_marker_and_foreign_bytes(self):
        self.crash('Intent')
        self.write(self.binding_path(), NORMAL)
        before = self.binding_path().read_bytes()
        marker = (self.admin / MARKER).read_bytes()
        process = subprocess.run([DRIVER], input=json.dumps({'state': str(self.root)}) + '\n',
                                 text=True, capture_output=True, timeout=10)
        self.assertNotEqual(process.returncode, 0)
        self.assertEqual(self.binding_path().read_bytes(), before)
        self.assertEqual((self.admin / MARKER).read_bytes(), marker)
        self.assertFalse((self.admin / LEDGER).exists())

    def test_existing_identity_cannot_authorize_history_deletion_even_in_same_scope(self):
        self.call('create', thread='child', binding=CUSTOM)
        result = self.call('create', thread='child', binding=CUSTOM)
        self.assertFalse(result['error']['allow_retire'])
        self.assertFalse((self.admin / MARKER).exists())
        self.assertEqual(result['pending'], ['child'])

    def test_archived_scope_cannot_silently_switch_to_default_or_current_credential(self):
        self.call('create', thread='child', binding=CUSTOM)
        self.assertIsNotNone(self.call('resolve', thread='child', binding=NORMAL)['error'])
        changed = {**CUSTOM, 'credential_id': 'newly-saved-credential'}
        self.assertIsNotNone(self.call('resolve', thread='child', binding=changed)['error'])
        self.assertEqual(self.call()['pending'], ['child'])
        self.assertTrue(self.call('resolve', thread='child', binding=CUSTOM)['result'])
        self.assertTrue(self.call('validate', thread='child', binding=CUSTOM)['result'])
        self.assertIsNotNone(self.call('validate', thread='child', binding=NORMAL)['error'])
        self.assertIsNotNone(self.call('validate', thread='missing', binding=CUSTOM)['error'])
        self.assertTrue(self.call('validate', thread='missing', binding=NORMAL)['result'])

    def test_legacy_owned_reference_can_be_preserved_but_missing_scope_cannot_delete(self):
        self.write(self.admin / LEDGER, {'thread_ids': ['old-child']})
        self.assertIsNotNone(self.call('resolve', thread='old-child', binding=NORMAL)['error'])
        self.assertEqual(self.call()['pending'], ['old-child'])
        self.assertTrue(self.call('preserve', thread='old-child')['result'])
        self.assertFalse(self.binding_path('old-child').exists())

    def test_unsafe_or_malformed_metadata_is_preserved(self):
        for value in ({}, {'thread_ids': [None]}, {'thread_ids': [' child']}, {'thread_ids': [True]}):
            self.write(self.admin / LEDGER, value)
            before = (self.admin / LEDGER).read_bytes()
            process = subprocess.run([DRIVER], input=json.dumps({'state': str(self.root)}) + '\n',
                                     text=True, capture_output=True, timeout=10)
            self.assertNotEqual(process.returncode, 0)
            self.assertEqual((self.admin / LEDGER).read_bytes(), before)
        (self.admin / LEDGER).unlink()
        self.call()
        self.binding_path().symlink_to(self.root / 'missing')
        result = self.call('create', thread='child', binding=NORMAL)
        self.assertFalse(result['error']['allow_retire'])
        self.assertTrue(self.binding_path().is_symlink())

    def test_native_bindings_are_readable_by_the_maintained_provider_store(self):
        from codex_provider import ProviderStore
        self.call('create', thread='child', binding=CUSTOM)
        store = ProviderStore(self.admin / 'codex-provider')
        self.assertEqual(store.thread_binding('child'), CUSTOM)
        self.call('resolve', thread='child', binding=CUSTOM)
        self.assertEqual(store.thread_binding('child'), CUSTOM)
        store.record_thread('legacy-normal', None)
        self.assertTrue(self.call('validate', thread='legacy-normal', binding=NORMAL)['result'])

    @unittest.skipUnless(os.environ.get('AGENTSDOCK_NATIVE_SERVER_BIN'), 'native daemon not built')
    def test_independent_daemon_recovers_metadata_before_real_authenticated_listener(self):
        import http.client
        self.crash('Intent')
        token = 'disposable-fork-recovery-secret'
        process = subprocess.Popen([os.environ['AGENTSDOCK_NATIVE_SERVER_BIN'], 'serve', '--state-dir', str(self.root), '--port', '0'],
                                   env={'PATH': '/nonexistent', 'AGENTSDOCK_AGENT_TOKEN': token},
                                   text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            self.assertTrue(select.select([process.stdout], [], [], 10)[0])
            event = json.loads(process.stdout.readline())
            self.assertFalse(event['client_api_ready'])
            self.assertFalse((self.admin / MARKER).exists())
            self.assertEqual(json.loads(self.binding_path().read_text()), CUSTOM)
            self.assertEqual(json.loads((self.admin / LEDGER).read_text())['thread_ids'], ['child'])
            connection = http.client.HTTPConnection(event['address'], timeout=5)
            try:
                connection.request('GET', '/internal/native/v1/status', headers={'X-AgentsDock-Token': token})
                response = connection.getresponse()
                self.assertEqual(response.status, 200)
                self.assertFalse(json.loads(response.read())['client_api_ready'])
            finally:
                connection.close()
        finally:
            if process.poll() is None:
                process.terminate()
            process.communicate(timeout=15)
        self.assertEqual(process.returncode, 0)
        self.assertEqual(self.call()['pending'], ['child'])

    @unittest.skipUnless(os.environ.get('AGENTSDOCK_NATIVE_SERVER_BIN'), 'native daemon not built')
    def test_daemon_never_listens_over_conflicting_provider_recovery(self):
        self.crash('Intent')
        self.write(self.binding_path(), NORMAL)
        marker = (self.admin / MARKER).read_bytes()
        failed = subprocess.run([os.environ['AGENTSDOCK_NATIVE_SERVER_BIN'], 'serve', '--state-dir', str(self.root), '--port', '0'],
                                env={'PATH': '/nonexistent', 'AGENTSDOCK_AGENT_TOKEN': 'disposable-recovery-secret'},
                                text=True, capture_output=True, timeout=15)
        self.assertNotEqual(failed.returncode, 0)
        self.assertEqual(failed.stdout, '')
        self.assertEqual((self.admin / MARKER).read_bytes(), marker)
        self.assertEqual(json.loads(self.binding_path().read_text()), NORMAL)

    @unittest.skipUnless(os.environ.get('AGENTSDOCK_NATIVE_SERVER_BIN'), 'native daemon not built')
    def test_daemon_preserves_only_nonstaged_active_or_parked_ownership_with_legacy_backend_defaults(self):
        cases = [
            ({'backend':'claude','codex_thread_id':'child'}, {}, True),
            ({'backend':'codex','session_id':'child'}, {}, True),
            ({'session_id':'child'}, {'AGENTSDOCK_BACKEND':'CODEX'}, True),
            ({'session_id':'child'}, {'ZENITHBOT_BACKEND':'codex'}, True),
            ({'session_id':'child'}, {}, False),
            ({'session_id':'child'}, {'AGENTSDOCK_BACKEND':'','ZENITHBOT_BACKEND':'codex'}, False),
            ({'backend':'codex','session_id':'child','_fork_initializing':True}, {}, False),
        ]
        for index,(row,environment,preserved) in enumerate(cases):
            with self.subTest(index=index):
                thread=f'child-{index}'
                row={key:thread if value=='child' else value for key,value in row.items()}
                self.assertTrue(self.call('create',thread=thread,binding=NORMAL)['result'])
                if index==0:
                    self.binding_path(thread).unlink()  # old ledger may lack binding
                self.write(self.root/'sessions.json',{'chat':{'id':'chat',**row,'future':{'v':2**110}}})
                process=subprocess.Popen([os.environ['AGENTSDOCK_NATIVE_SERVER_BIN'],'serve','--state-dir',str(self.root),'--port','0'],
                                         env={'PATH':'/nonexistent','AGENTSDOCK_AGENT_TOKEN':'disposable-ownership-secret',**environment},
                                         text=True,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
                try:
                    self.assertTrue(select.select([process.stdout],[],[],10)[0])
                    event=json.loads(process.stdout.readline());self.assertFalse(event['client_api_ready'])
                    pending=json.loads((self.admin/LEDGER).read_text())['thread_ids']
                    self.assertEqual(thread not in pending,preserved)
                    snapshot=json.loads((self.root/'sessions.json').read_text())
                    self.assertEqual(snapshot['chat']['future'],{'v':2**110})
                finally:
                    if process.poll() is None:process.terminate()
                    process.communicate(timeout=15)
                self.assertEqual(process.returncode,0)
