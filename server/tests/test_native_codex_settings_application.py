"""Owned process crashes across settings/session commits; no SDK/UI acceptance."""
import json
import http.client
import os
from pathlib import Path
import select
import subprocess
import tempfile
import unittest

import codex_provider as provider
from native_transaction_guard import require_recovered_sessions
from server.tests import test_native_codex_reconfiguration as contract

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_SETTINGS_DRIVER')
CREDENTIALS = os.environ.get('AGENTSDOCK_NATIVE_CREDENTIAL_DRIVER')
OLD = {'base_url': 'https://old.example.invalid/v1', 'api_key': 'owned-old-application-key', 'model': 'old-model'}
NEW = {'base_url': 'https://new.example.invalid/v1', 'api_key': 'owned-new-application-key', 'model': 'new-model'}
MARKER = 'provider-change-transaction.json'


@unittest.skipUnless(DRIVER and CREDENTIALS, 'native application/settings drivers not built')
class NativeSettingsApplicationTests(unittest.IsolatedAsyncioTestCase):
    reference_run = contract.NativeCodexReconfigurationTests.reference_run

    @classmethod
    def setUpClass(cls):
        cls.reference = contract.application_functions()

    def seed(self, root):
        root.mkdir(mode=0o700)
        (root / '.native-settings-fixture').touch(mode=0o600)
        store = provider.ProviderStore(root / 'admin/codex-provider')
        store.save(OLD)
        old = store.registration()
        rows = {'busy': {'id': 'busy', 'backend': 'codex', 'session_id': 'active-thread',
                         'codex_provider': 'custom', 'codex_provider_binding': provider.legacy_binding(OLD),
                         'model': 'my-model', 'effort': 'high', 'codex_goal': {'status': 'active'},
                         '_private_future': {'retain': 2 ** 100}},
                'parked': {'id': 'parked', 'backend': 'claude', 'session_id': 'claude-parent',
                           'codex_thread_id': 'parked-thread', 'codex_provider': 'custom', 'archived': True},
                'normal': {'id': 'normal', 'codex_provider': 'default'},
                'default-pending': {'id': 'default-pending', 'codex_provider': 'custom',
                                    '_codex_provider_pending': {'codex_provider': 'default'}}}
        (root / 'sessions.json').write_text(json.dumps(rows))
        store._atomic(store._binding_name('parked-thread'), {'binding': provider.legacy_binding(OLD), 'future': True})
        return store, old, rows

    def run_native(self, root, **options):
        result = subprocess.run([DRIVER], input=json.dumps({'state': str(root), **options}) + '\n',
                                env={'PATH': '/nonexistent'}, text=True, capture_output=True, timeout=15)
        for key in (OLD['api_key'], NEW['api_key']):
            self.assertNotIn(key, result.stdout + result.stderr)
        return result

    def native(self, root, **options):
        result = self.run_native(root, **options)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def checkpoint(self, root, stage, selected=NEW):
        process = subprocess.Popen([DRIVER], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True, env={'PATH': '/nonexistent'})
        self.addCleanup(self.stop, process)
        process.stdin.write(json.dumps({'state': str(root), 'op': 'change', 'selection': selected, 'pause': stage}) + '\n')
        process.stdin.flush()
        self.assertTrue(select.select([process.stdout], [], [], 10)[0], 'application checkpoint timed out')
        line = process.stdout.readline()
        if not line:
            self.fail('checkpoint exited: ' + process.stderr.read())
        self.assertEqual(json.loads(line), {'stage': stage})
        return process

    @staticmethod
    def stop(process):
        if process.poll() is None:
            process.kill()
        process.communicate(timeout=10)

    async def test_replace_and_forget_match_application_and_preserve_live_owners(self):
        for selected in (NEW, None):
            with self.subTest(reset=selected is None), tempfile.TemporaryDirectory() as directory:
                root = Path(directory) / 'state'
                store, old, rows = self.seed(root)
                output = self.native(root, op='change', selection=selected)
                expected, threads, changed = await self.reference_run(rows, old, output['selection'])
                self.assertEqual(output['sessions'], expected)
                self.assertEqual(output['result']['changed'], changed)
                self.assertFalse(output['pending'])
                self.assertEqual(output['sessions']['busy']['codex_goal']['status'], 'active')
                self.assertEqual(output['sessions']['busy']['model'], 'my-model')
                self.assertEqual(output['sessions']['busy']['session_id'], 'active-thread')
                for thread, scope in threads:
                    self.assertEqual(store.thread_binding(thread)['credential_id'], scope['credential_id'])
                self.assertTrue(store.thread_binding('parked-thread')['future'])
                self.assertEqual(self.native(root)['sessions'], expected)

    async def test_every_commit_window_recovers_without_changing_live_history_or_identity(self):
        for selected in (NEW, None):
            decisions = {'Intent': False, 'Pins': False, 'Pointer': True, 'Pending': True,
                         'core-Prepared': False, 'core-Record': False, 'core-Committed': True,
                         'core-Pointer': True, 'core-Retired': True}
            for stage, committed in decisions.items():
                with self.subTest(reset=selected is None, stage=stage), tempfile.TemporaryDirectory() as directory:
                    root = Path(directory) / 'state'
                    store, old, rows = self.seed(root)
                    process = self.checkpoint(root, stage, selected)
                    marker = root / 'admin' / MARKER
                    self.assertEqual(marker.stat().st_mode & 0o777, 0o600)
                    with self.assertRaisesRegex(RuntimeError, 'Native provider (application change|settings transaction) recovery'):
                        require_recovered_sessions(root / 'sessions.json')
                    self.stop(process)
                    recovered = self.native(root)
                    current = store.registration()
                    self.assertFalse(marker.exists())
                    self.assertFalse(recovered['pending'])
                    if committed:
                        expected, _, _ = await self.reference_run(rows, old, current)
                        self.assertEqual(recovered['sessions'], expected)
                    else:
                        expected = json.loads(json.dumps(rows))
                        if stage != 'Intent':
                            for row in expected.values():
                                if row.get('codex_provider') == 'custom':
                                    row.update(codex_provider_revision=old['credential_id'], codex_provider_binding=provider.binding(old))
                        self.assertEqual(recovered['sessions'], expected)
                        self.assertEqual(current['credential_id'], old['credential_id'])
                    self.assertEqual(self.native(root)['sessions'], recovered['sessions'])

    @unittest.skipUnless(os.environ.get('AGENTSDOCK_NATIVE_SERVER_BIN'), 'independent server not built')
    async def test_standalone_startup_recovers_before_real_authenticated_http_admission(self):
        binary = os.environ['AGENTSDOCK_NATIVE_SERVER_BIN']
        for stage in ('Pins', 'Pointer'):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory() as directory:
                root = Path(directory) / 'state'
                store, old, rows = self.seed(root)
                process = self.checkpoint(root, stage)
                self.stop(process)
                daemon = subprocess.Popen([binary, 'serve', '--state-dir', str(root), '--port', '0'],
                                          env={'PATH': '/nonexistent', 'HOME': directory,
                                               'AGENTSDOCK_AGENT_TOKEN': 'owned-native-http-token'},
                                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                try:
                    self.assertTrue(select.select([daemon.stdout], [], [], 10)[0], 'startup timed out')
                    line = daemon.stdout.readline()
                    if not line:
                        self.fail(daemon.stderr.read())
                    receipt = json.loads(line)
                    self.assertFalse(receipt['client_api_ready'])
                    port = int(receipt['address'].rsplit(':', 1)[1])
                    for token, expected_status in ((None, 401), ('owned-native-http-token', 200)):
                        connection = http.client.HTTPConnection('127.0.0.1', port, timeout=3)
                        try:
                            connection.request('GET', '/internal/native/v1/status', headers={} if token is None else {'X-AgentsDock-Token': token})
                            response = connection.getresponse()
                            self.assertEqual(response.status, expected_status)
                            body = response.read()
                            if token:
                                self.assertFalse(json.loads(body)['client_api_ready'])
                        finally:
                            connection.close()
                    self.assertFalse((root / 'admin' / MARKER).exists())
                    persisted = json.loads((root / 'sessions.json').read_text())
                    if stage == 'Pointer':
                        expected, _, _ = await self.reference_run(rows, old, store.registration())
                        self.assertEqual(persisted, expected)
                    else:
                        self.assertNotIn('_codex_provider_pending', persisted['busy'])
                        self.assertEqual(persisted['busy']['codex_provider_revision'], old['credential_id'])
                    daemon.terminate()
                    self.assertEqual(daemon.wait(timeout=15), 0)
                finally:
                    if daemon.poll() is None:
                        daemon.kill()
                    daemon.communicate(timeout=10)

    async def test_unfinished_application_change_fences_raw_store_writes_and_foreign_pointer(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'state'
            store, old, _ = self.seed(root)
            process = self.checkpoint(root, 'Pointer')
            self.stop(process)
            marker = root / 'admin' / MARKER
            before = marker.read_bytes()
            result = subprocess.run([CREDENTIALS], input=json.dumps({'state': str(root), 'operations': [{'op': 'reset'}]}) + '\n',
                                    env={'PATH': '/nonexistent'}, text=True, capture_output=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(result.stdout)[0]['status'], 503)
            store._atomic('settings.json', {'connection_epoch': 880})
            foreign = (store.root / 'settings.json').read_bytes()
            result = self.run_native(root)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(result.stdout)['error']['status'], 503)
            self.assertEqual(marker.read_bytes(), before)
            self.assertEqual((store.root / 'settings.json').read_bytes(), foreign)

    async def test_foreign_thread_binding_rejects_change_before_pinning_session_or_pointer(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'state'
            store, old, rows = self.seed(root)
            store.record_thread('active-thread', None)
            before = (root / 'sessions.json').read_bytes()
            output = self.native(root, op='change', selection=NEW)
            self.assertEqual(output['error']['status'], 409)
            self.assertEqual(json.loads((root / 'sessions.json').read_bytes()), json.loads(before))
            self.assertEqual(store.registration()['credential_id'], old['credential_id'])
            self.assertEqual(self.native(root)['sessions'], rows)

    async def test_foreign_credential_after_pointer_keeps_recovery_marker(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'state'
            store, _, _ = self.seed(root)
            process = self.checkpoint(root, 'Pointer')
            self.stop(process)
            current = store.registration()
            name = f"credential-{current['credential_id']}.json"
            record = json.loads((store.root / name).read_text())
            record['api_key'] = 'foreign-owned-test-key'
            store._atomic(name, record)
            before = (store.root / name).read_bytes()
            self.assertEqual(self.native(root)['error']['status'], 503)
            self.assertTrue((root / 'admin' / MARKER).exists())
            self.assertEqual((store.root / name).read_bytes(), before)
