"""Actual Rust ownership/commit crashes against maintained session semantics."""
import ast
import asyncio
import copy
import http.client
import json
import os
from pathlib import Path
import select
import shutil
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import AsyncMock

import codex_provider as provider
from native_transaction_guard import require_recovered_sessions

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_HANDOFF_DRIVER')
OLD = {'base_url': 'https://original.invalid/v1', 'api_key': 'original-synthetic-handoff-key', 'model': 'old-model'}
NEW = {'base_url': 'https://replacement.invalid/v1', 'api_key': 'replacement-synthetic-handoff-key', 'model': 'new-model'}
NOW = '2030-01-01T00:00:00Z'
MARKER = 'provider-handoff-transaction.json'


@unittest.skipUnless(DRIVER and Path(DRIVER).is_file(), 'native handoff driver not built')
class NativeHandoffTests(unittest.IsolatedAsyncioTestCase):
    def seed(self, root):
        root.mkdir(mode=0o700)
        (root / '.native-handoff-fixture').touch(mode=0o600)
        store = provider.ProviderStore(root / 'admin/codex-provider')
        store.save(OLD)
        old = store.selection(include_key=True, include_revision=True)
        store.record_thread('native-thread', old)
        store.save(NEW)
        current = store.registration()
        row = {'id': 'chat', 'backend': 'codex', 'session_id': 'native-thread', 'codex_provider': 'custom',
               'codex_provider_revision': old['credential_id'], 'codex_provider_binding': provider.binding(old),
               'model': 'old-model', 'effort': 'low', 'title': 'Keep user title', '_private_future': {'value': 2**100},
               'codex_goal': {'status': 'paused'}, '_codex_subagent_limit_applied': 3,
               '_codex_provider_pending_reason': 'old-reason', 'updated_at': 'before',
               '_codex_provider_pending': {'codex_provider': 'custom', 'codex_provider_revision': current['credential_id'],
                    'codex_provider_binding': provider.binding(current), 'model': 'new-model', 'effort': None,
                    '_codex_provider_removed': False}}
        (root / 'sessions.json').write_text(json.dumps({'chat': row}))
        return store, row

    def call(self, root, **options):
        result = subprocess.run([DRIVER], input=json.dumps({'state': str(root), **options}) + '\n', text=True,
                                capture_output=True, env={'PATH': '/nonexistent'}, timeout=15)
        self.assertEqual(result.returncode, 0, result.stderr)
        for key in (OLD['api_key'], NEW['api_key']):
            self.assertNotIn(key, result.stdout + result.stderr)
        return json.loads(result.stdout)

    def pause(self, root, stage):
        process = subprocess.Popen([DRIVER], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   text=True, env={'PATH': '/nonexistent'})
        self.addCleanup(self.stop, process)
        process.stdin.write(json.dumps({'state': str(root), 'pause': stage}) + '\n')
        process.stdin.flush()
        self.assertTrue(select.select([process.stdout], [], [], 10)[0], 'handoff stage not observed')
        self.assertEqual(json.loads(process.stdout.readline()), {'stage': stage})
        return process

    @staticmethod
    def stop(process):
        if process.poll() is None:
            process.kill()
        process.communicate(timeout=10)

    async def reference(self, root, row):
        names = {'apply_codex_provider_when_idle', 'session_codex_thread_id'}
        source = Path(__file__).parents[1] / 'agent_server.py'
        nodes = [node for node in ast.parse(source.read_text()).body if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name in names]
        store = SimpleNamespace(sessions={'chat': copy.deepcopy(row)}, _lock=asyncio.Lock(), save=AsyncMock())
        scope = {'STORE': store, 'CODEX_PROVIDER_STORE': provider.ProviderStore(root / 'admin/codex-provider'),
                 'codex_provider': provider, 'Any': object, 'DEFAULT_BACKEND': 'codex', 'BACKEND_CODEX': 'codex',
                 'asyncio': asyncio, 'SESSION_TURN_TASKS': {}, 'CODEX_NATIVE_ACTION_TASKS': {}, 'BUSY_SESSIONS': set(),
                 'ACTIVE': {}, 'SERVER_MAINTENANCE_SESSIONS': set(), 'SIDE_QUESTIONS': SimpleNamespace(active_session_ids=lambda: set()),
                 'codex_session_has_live_subagents': lambda _: False, 'existing_codex_app_server_manager': lambda _: None,
                 'CODEX_GOAL_SYNC_GENERATIONS': {'chat': 7}, 'broadcast_codex_provider_changed': AsyncMock(), 'now_iso': lambda: NOW}
        exec(compile(ast.Module(body=nodes, type_ignores=[]), str(source), 'exec'), scope)
        self.assertTrue(await scope['apply_codex_provider_when_idle']('chat'))
        return store.sessions['chat']

    async def test_commit_matches_actual_application_and_legacy_binding_reader(self):
        with tempfile.TemporaryDirectory(prefix='handoff-contract-') as directory:
            root = Path(directory) / 'native'
            store, row = self.seed(root)
            reference = Path(directory) / 'python'
            shutil.copytree(root, reference)
            expected = await self.reference(reference, row)
            credentials = {path.name: path.read_bytes() for path in store.root.glob('credential-*.json')}
            result = self.call(root)
            self.assertEqual(result['sessions']['chat'], expected)
            self.assertEqual(store.thread_binding('native-thread'), provider.ProviderStore(reference / 'admin/codex-provider').thread_binding('native-thread'))
            self.assertEqual({path.name: path.read_bytes() for path in store.root.glob('credential-*.json')}, credentials)
            self.assertFalse(result['pending'])
            store.require_thread('native-thread', store.for_session(expected))

    async def test_chat_without_native_thread_updates_only_its_session_selection(self):
        with tempfile.TemporaryDirectory(prefix='handoff-no-thread-') as directory:
            root = Path(directory) / 'native'
            store, row = self.seed(root)
            row.pop('session_id')
            (root / 'sessions.json').write_text(json.dumps({'chat': row}))
            binding = (store.root / store._binding_name('native-thread')).read_bytes()
            reference = Path(directory) / 'python'; shutil.copytree(root, reference)
            expected = await self.reference(reference, row)
            self.assertEqual(self.call(root)['sessions']['chat'], expected)
            self.assertEqual((store.root / store._binding_name('native-thread')).read_bytes(), binding)

    @unittest.skipUnless(os.environ.get('AGENTSDOCK_NATIVE_CODEX_RUNTIME_DRIVER') and os.environ.get('AGENTSDOCK_NATIVE_CODEX_FIXTURE'), 'native runtime/fixture not built')
    async def test_unfinished_transaction_prevents_another_sdk_from_starting(self):
        with tempfile.TemporaryDirectory(prefix='handoff-no-sdk-') as directory:
            root = Path(directory) / 'state'
            self.seed(root)
            process = self.pause(root, 'Decision'); self.stop(process)
            pid_file = Path(directory) / 'sdk.pid'
            result = subprocess.run([os.environ['AGENTSDOCK_NATIVE_CODEX_RUNTIME_DRIVER']], text=True, capture_output=True,
                input=json.dumps({'executable': os.environ['AGENTSDOCK_NATIVE_CODEX_FIXTURE'], 'cwd': str(root),
                    'environment': {'PATH': '/nonexistent', 'AGENTSDOCK_CODEX_RPC_FIXTURE': '1', 'AGENTSDOCK_CODEX_RPC_PID_FILE': str(pid_file)},
                    'provider_state_dir': str(root), 'provider_thread_id': 'native-thread'}) + '\n', timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(pid_file.exists())
            self.assertTrue((root / 'admin' / MARKER).is_file())

    async def test_killed_process_recovery_covers_decision_binding_session_and_retirement(self):
        for stage in ('Intent', 'Decision', 'Binding', 'Session', 'Finished'):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory(prefix='handoff-crash-') as directory:
                root = Path(directory) / 'state'
                store, row = self.seed(root)
                before_binding = store.thread_binding('native-thread')
                process = self.pause(root, stage)
                self.stop(process)
                marker = root / 'admin' / MARKER
                if stage != 'Finished':
                    with self.assertRaisesRegex(RuntimeError, 'handoff'):
                        require_recovered_sessions(root / 'sessions.json')
                    self.assertTrue(marker.is_file())
                result = self.call(root, op='recover')
                if stage == 'Intent':
                    self.assertEqual(result['sessions']['chat'], row)
                    self.assertEqual(store.thread_binding('native-thread'), before_binding)
                else:
                    self.assertNotIn('_codex_provider_pending', result['sessions']['chat'])
                    self.assertEqual(result['sessions']['chat']['model'], 'new-model')
                    self.assertEqual(store.thread_binding('native-thread')['credential_id'], store.revision())
                self.assertFalse(marker.exists())
                self.assertFalse(self.call(root, op='recover')['result']['recovered'])

    async def test_cancelled_caller_does_not_cancel_the_committed_registry_workflow(self):
        with tempfile.TemporaryDirectory(prefix='handoff-cancel-') as directory:
            root = Path(directory) / 'state'
            store, _ = self.seed(root)
            result = self.call(root, op='cancel')
            self.assertTrue(result['result']['caller_cancelled'])
            self.assertFalse(result['pending'])
            self.assertNotIn('_codex_provider_pending', result['sessions']['chat'])
            self.assertEqual(store.thread_binding('native-thread')['credential_id'], store.revision())

    async def test_foreign_binding_credential_or_managed_session_preserves_recovery_evidence(self):
        for kind in ('binding', 'credential', 'session'):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory(prefix='handoff-conflict-') as directory:
                root = Path(directory) / 'state'
                store, _ = self.seed(root)
                process = self.pause(root, 'Decision')
                self.stop(process)
                if kind == 'binding':
                    path = store.root / store._binding_name('native-thread')
                    path.write_text(json.dumps({'binding': 'f' * 64, 'credential_id': 'e' * 32}))
                elif kind == 'credential':
                    path = store.root / f'credential-{store.revision()}.json'
                    record = json.loads(path.read_text()); record['api_key'] = 'foreign-key'; path.write_text(json.dumps(record))
                else:
                    path = root / 'sessions.json'
                    records = json.loads(path.read_text()); records['chat']['model'] = 'foreign-model'; path.write_text(json.dumps(records))
                before = path.read_bytes()
                marker = root / 'admin' / MARKER
                intent = marker.read_bytes()
                result = self.call(root, op='recover')
                self.assertIn('error', result)
                self.assertEqual(path.read_bytes(), before)
                self.assertEqual(marker.read_bytes(), intent)

    async def test_unrelated_title_edit_survives_recovery(self):
        with tempfile.TemporaryDirectory(prefix='handoff-title-') as directory:
            root = Path(directory) / 'state'
            self.seed(root)
            process = self.pause(root, 'Binding'); self.stop(process)
            path = root / 'sessions.json'
            records = json.loads(path.read_text()); records['chat']['title'] = 'Edited while offline'; path.write_text(json.dumps(records))
            result = self.call(root, op='recover')
            self.assertEqual(result['sessions']['chat']['title'], 'Edited while offline')
            self.assertEqual(result['sessions']['chat']['model'], 'new-model')

    async def test_busy_or_incomplete_descendant_restore_cannot_begin_publication(self):
        for activity in ({'turn_tasks': True}, {'active_turn': True}, {'maintenance': True}, {'side_question': True}, {'live_subagents': True}):
            with tempfile.TemporaryDirectory(prefix='handoff-busy-') as directory:
                root = Path(directory) / 'state'
                self.seed(root)
                before = (root / 'sessions.json').read_bytes()
                self.assertFalse(self.call(root, activity=activity)['result']['applied'])
                self.assertEqual((root / 'sessions.json').read_bytes(), before)
                self.assertFalse((root / 'admin' / MARKER).exists())
        with tempfile.TemporaryDirectory(prefix='handoff-restore-') as directory:
            root = Path(directory) / 'state'
            self.seed(root)
            path = root / 'sessions.json'; records = json.loads(path.read_text())
            records['chat']['_codex_provider_unarchive_pending'] = ['native-child']; path.write_text(json.dumps(records))
            self.assertEqual(self.call(root)['error']['status'], 409)
            self.assertFalse((root / 'admin' / MARKER).exists())
            records['chat'].pop('_codex_provider_unarchive_pending')
            records['chat']['_codex_provider_restore_tree'] = {'version': 1}
            path.write_text(json.dumps(records))
            self.assertEqual(self.call(root)['error']['status'], 409)
            self.assertFalse((root / 'admin' / MARKER).exists())

    async def test_same_binding_model_change_uses_the_durable_decision(self):
        for stage in ('Intent', 'Decision'):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory(prefix='handoff-same-binding-') as directory:
                root = Path(directory) / 'state'
                self.seed(root)
                first = self.call(root)['sessions']['chat']
                first['_codex_provider_pending'] = {key: first.get(key) for key in provider.RUNTIME_FIELDS}
                first['_codex_provider_pending']['model'] = 'explicit-other-model'
                (root / 'sessions.json').write_text(json.dumps({'chat': first}))
                process = self.pause(root, stage); self.stop(process)
                intent = json.loads((root / 'admin' / MARKER).read_text())
                self.assertEqual(intent['before'], intent['after'])
                row = self.call(root, op='recover')['sessions']['chat']
                self.assertEqual(row['model'], 'new-model' if stage == 'Intent' else 'explicit-other-model')

    async def test_forget_can_publish_normal_binding_without_reopening_revoked_credentials(self):
        with tempfile.TemporaryDirectory(prefix='handoff-forget-') as directory:
            root = Path(directory) / 'state'
            store, row = self.seed(root)
            store.reset()
            row['_codex_provider_pending'].update(codex_provider_revision=None, codex_provider_binding=None, _codex_provider_removed=True)
            (root / 'sessions.json').write_text(json.dumps({'chat': row}))
            result = self.call(root)
            self.assertNotIn('error', result)
            self.assertTrue(result['sessions']['chat']['_codex_provider_removed'])
            self.assertEqual(store.thread_binding('native-thread'), {'binding': None, 'credential_id': None})

    async def test_legacy_root_modes_keep_private_intent_and_original_permissions(self):
        for mode in (0o755, 0o750):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory(prefix='handoff-modes-') as directory:
                root = Path(directory) / 'state'
                self.seed(root); root.chmod(mode)
                process = self.pause(root, 'Intent')
                self.assertEqual((root / 'admin' / MARKER).stat().st_mode & 0o777, 0o600)
                self.stop(process)
                self.call(root, op='recover')
                self.assertEqual(root.stat().st_mode & 0o777, mode)

    async def test_malformed_intent_is_not_discarded_or_allowed_into_legacy_reader(self):
        with tempfile.TemporaryDirectory(prefix='handoff-malformed-') as directory:
            root = Path(directory) / 'state'
            self.seed(root)
            marker = root / 'admin' / MARKER
            marker.write_bytes(b'{"version":100,"unknown":"keep"}')
            before = (root / 'sessions.json').read_bytes()
            result = self.call(root, op='recover')
            self.assertIn('error', result)
            self.assertEqual(marker.read_bytes(), b'{"version":100,"unknown":"keep"}')
            self.assertEqual((root / 'sessions.json').read_bytes(), before)
            with self.assertRaisesRegex(RuntimeError, 'handoff'):
                require_recovered_sessions(root / 'sessions.json')

    @unittest.skipUnless(os.environ.get('AGENTSDOCK_NATIVE_SERVER_BIN'), 'independent server not built')
    async def test_independent_daemon_recovers_before_authenticated_admission(self):
        with tempfile.TemporaryDirectory(prefix='handoff-daemon-') as directory:
            root = Path(directory) / 'state'
            store, _ = self.seed(root)
            process = self.pause(root, 'Decision'); self.stop(process)
            daemon = subprocess.Popen([os.environ['AGENTSDOCK_NATIVE_SERVER_BIN'], 'serve', '--state-dir', str(root), '--port', '0'],
                                      env={'PATH': '/nonexistent', 'HOME': directory, 'AGENTSDOCK_AGENT_TOKEN': 'synthetic-handoff-token'},
                                      stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            try:
                self.assertTrue(select.select([daemon.stdout], [], [], 10)[0], 'native startup timed out')
                line = daemon.stdout.readline()
                self.assertTrue(line, daemon.stderr.read() if daemon.poll() is not None else 'no receipt')
                receipt = json.loads(line)
                self.assertFalse(receipt['client_api_ready'])
                connection = http.client.HTTPConnection('127.0.0.1', int(receipt['address'].rsplit(':', 1)[1]), timeout=3)
                connection.request('GET', '/internal/native/v1/status', headers={'X-AgentsDock-Token': 'synthetic-handoff-token'})
                response = connection.getresponse(); self.assertEqual(response.status, 200); response.read(); connection.close()
                self.assertFalse((root / 'admin' / MARKER).exists())
                row = json.loads((root / 'sessions.json').read_text())['chat']
                self.assertNotIn('_codex_provider_pending', row)
                self.assertEqual(store.thread_binding('native-thread')['credential_id'], store.revision())
            finally:
                if daemon.poll() is None:
                    daemon.terminate()
                daemon.communicate(timeout=10)
