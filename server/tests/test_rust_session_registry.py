"""Native registry across a real process and legacy sessions.json contract.

This is persistence/domain acceptance, not public HTTP/provider/UI acceptance.
The native driver cannot find Python and refuses unmarked state directories.
"""
import asyncio
import copy
import json
import os
from pathlib import Path
import random
import select
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import agent_server as server

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_SESSION_REGISTRY_DRIVER')


@unittest.skipUnless(DRIVER and Path(DRIVER).is_file(), 'native registry driver not built')
class NativeSessionRegistryTests(unittest.IsolatedAsyncioTestCase):
    async def test_interpreter_free_delete_uses_actual_authority_and_revision(self):
        from server.tests.test_rust_session_deletion import route
        with tempfile.TemporaryDirectory(prefix='native-delete-contract-') as directory:
            state=Path(directory)/'state';process=self.start_driver(state)
            deleted={'id':'deleted','provider_cross_chat_routes':[route(1,'peer')]}
            peer={'id':'peer','provider_cross_chat_routes':[route(2,'deleted',reverse=1)],'_private_future':{'retain':True}}
            for row in (deleted,peer):self.assertIn('ok',self.call(process,{'op':'insert_prepared','session':row,'save':'durable'}))
            snapshot=self.call(process,{'op':'snapshot'})['ok'];revision=snapshot['revision']
            request={'op':'delete_session','id':'deleted','now':'2026-12-12T00:00:00Z','transaction':True,
                     'expected_revision':revision,'audits':{'peer':{'stored':None,'normalized':[]}},'audit_ids':['audit_'+'f'*32]}
            stale={**request,'expected_revision':revision-1};self.assertEqual(self.call(process,stale)['error']['status'],409)
            wrong={**request,'audits':{'peer':{'stored':['wrong-profile-audit'],'normalized':[]}}}
            self.assertEqual(self.call(process,wrong)['error']['status'],409)
            self.assertIn('deleted',self.call(process,{'op':'snapshot'})['ok']['sessions'])
            result=self.call(process,request)['ok']['result'];self.assertEqual(result,{'deleted':True,'cleanup':True})
            self.stop_driver(process);process=self.start_driver(state)
            records=self.call(process,{'op':'snapshot'})['ok']['sessions'];self.assertNotIn('deleted',records)
            self.assertEqual(records['peer']['provider_cross_chat_routes'],[])
            self.assertEqual(records['peer']['_revoked_provider_cross_chat_route_ids'],['route_'+'2'*32])
            self.assertEqual(records['peer']['_private_future'],{'retain':True})
            current=self.call(process,{'op':'snapshot'})['ok']['revision']
            retry=self.call(process,{**request,'expected_revision':current})
            self.assertEqual(retry['ok']['result'],{'deleted':False,'cleanup':False})

    async def test_interpreter_free_restart_projection_commits_and_reopens(self):
        with tempfile.TemporaryDirectory(prefix='native-restart-projection-') as directory:
            state=Path(directory)/'state'
            process=self.start_driver(state)
            record={'id':'a','backend':'codex','codex_goal':{'status':'active','objective':'retain objective'},
                    'codex_needs_user_action':0,'codex_pending_interaction_count':False,
                    '_codex_token_usage_terminal':True,'_private_future':{'retain':[1,2,3]}}
            self.assertIn('ok',self.call(process,{'op':'insert_prepared','session':record,'save':'durable'}))
            request={'op':'restart_projection','id':'a','now':'fixed-now','transaction':True,
                'observation':{'backend':' CODEX ','text':{'claude_permission_mode':'bad','cursor_permission_mode':'default',
                    'opencode_permission_mode':'plan','provider_jobs_access':' BLOCKED ','effort':'extra-high','cursor_identity':''},
                    'gemini_permission_missing':True,'cursor_identity_present':False,'null_defaults':['codex_approval_policy'],
                    'profile_missing':True,'goal_active':True,'terminal_marker_present':True,'provider_id':'thread','session_id':'a'},
                'defaults':{'claude_permission_mode':'default','cursor_permission_mode':'default','opencode_permission_mode':'default',
                    'provider_jobs_access':'blocked','codex_approval_policy':'never','codex_permission_profile':None},
                'effort_aliases':{'extra-high':'xhigh'},'efforts':['low','medium','high','xhigh']}
            response=self.call(process,request)
            self.assertEqual(response['ok']['result']['index'],['thread','a'])
            self.assertTrue(response['ok']['result']['changed'])
            self.stop_driver(process)
            process=self.start_driver(state)
            row=self.call(process,{'op':'snapshot'})['ok']['sessions']['a']
            self.assertEqual(row['codex_goal'],{'status':'paused','objective':'retain objective'})
            self.assertEqual(row['_codex_goal_reconciliation_required']['recorded_at'],'fixed-now')
            self.assertEqual(row['_private_future'],{'retain':[1,2,3]})
            self.assertEqual(row['effort'],'xhigh')
            self.assertIs(row['codex_pending_interaction_count'],False)
            self.assertIs(type(row['codex_needs_user_action']),int)
            self.assertNotIn('_codex_token_usage_terminal',row)

    def start_driver(self, state):
        state.mkdir(mode=0o700, exist_ok=True)
        (state / '.native-registry-fixture').touch(mode=0o600)
        process = subprocess.Popen([DRIVER, str(state)], stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            env={'PATH': '/nonexistent', 'HOME': str(state)})
        self.addCleanup(self.stop_driver, process)
        return process

    def stop_driver(self, process):
        if process.poll() is None:
            try:
                self.call(process, {'op': 'shutdown'})
                process.wait(timeout=5)
            except Exception:
                process.kill()
                process.wait(timeout=5)
        for stream in (process.stdin, process.stdout, process.stderr):
            stream.close()

    def call(self, process, request):
        process.stdin.write(json.dumps(request) + '\n')
        process.stdin.flush()
        self.assertTrue(select.select([process.stdout], [], [], 5)[0], 'native registry timed out')
        line = process.stdout.readline()
        self.assertTrue(line, 'native registry exited unexpectedly')
        return json.loads(line)

    async def test_real_registry_matches_legacy_mutations_persistence_and_restart(self):
        with tempfile.TemporaryDirectory(prefix='native-registry-contract-') as directory:
            root = Path(directory)
            native = root / 'native'
            native.mkdir(mode=0o700)
            seed = random.Random(28)
            records = {}
            for index in range(30):
                sid = f'session-{index:02}'
                records[sid] = {'id': sid, 'title': 'New chat', 'backend': seed.choice(['codex', 'claude']),
                    'folder': seed.choice(['General', '中文', 'ß']), 'pinned': index % 5 == 0,
                    'archived': index % 7 == 0, 'sort_order': None if index % 3 == 0 else index * 1000,
                    'latest_agent_event_seq': 2**100 + index, 'last_read_agent_event_seq': 2**99,
                    'created_at': '2026-12-01', 'updated_at': '2026-12-02',
                    '_title_source': 'placeholder', '_title_auto_value': 'New chat',
                    'private_future_field': {'$serde_json::private::Number': '123', 'payload': 'context\n' * 1000}}
            shuffled = list(records.items())
            seed.shuffle(shuffled)
            records = dict(shuffled)
            (native / 'sessions.json').write_text(json.dumps(records))
            process = self.start_driver(native)
            store = server.SessionStore()
            store.sessions = copy.deepcopy(records)
            legacy_root = root / 'legacy'
            legacy_root.mkdir(mode=0o700)
            timestamp = '2026-12-12T00:00:00Z'
            with (patch.object(server, 'STATE_DIR', legacy_root),
                  patch.object(server, 'SESSIONS_FILE', legacy_root / 'sessions.json'),
                  patch.object(server, 'ensure_dirs', lambda *args: None),
                  patch.object(server, 'now_iso', return_value=timestamp),
                  patch.dict(os.environ, {'AGENTSDOCK_RUST_STORAGE': '0'})):
                async def invoke(name, *args, **kwargs):
                    method = getattr(type(store), name)
                    method = getattr(method, '__wrapped__', method)
                    return await method(store, *args, **kwargs)
                await invoke('ensure_sort_orders')
                self.assertIn('ok', self.call(process, {'op': 'repair_order'}))
                for index in range(70):
                    sid = seed.choice(list(records))
                    operation = seed.choice(['mark_read', 'mark_unread', 'backend_started', 'reorder', 'adopt_title'])
                    request = {'op': operation, 'id': sid, 'now': timestamp}
                    if operation == 'mark_read':
                        requested = seed.choice([None, 0, 2**101, -1])
                        request['requested'] = requested
                        legacy = lambda: invoke('mark_read', sid, requested)
                    elif operation == 'mark_unread':
                        legacy = lambda: invoke('mark_unread', sid)
                    elif operation == 'backend_started':
                        backend = seed.choice(['codex', 'claude'])
                        request['backend'] = backend
                        legacy = lambda: invoke('mark_backend_started', sid, backend)
                    elif operation == 'reorder':
                        direction = seed.choice(['up', 'down'])
                        request['direction'] = direction
                        legacy = lambda: invoke('reorder', sid, direction=direction)
                    else:
                        title = f'Prompt {index}'
                        request['request'] = {'title': title, 'source': 'prompt', 'prompt_seed': 'fixture text'}
                        legacy = lambda: invoke('adopt_auto_title', sid, title, source='prompt', prompt_seed='fixture text')
                    try:
                        await legacy()
                    except server.HTTPException as error:
                        self.assertEqual(self.call(process, request)['error']['status'], error.status_code)
                    else:
                        self.assertIn('ok', self.call(process, request))
                    snapshot = self.call(process, {'op': 'snapshot'})['ok']['sessions']
                    self.assertEqual(snapshot, store.sessions, operation)
                await store.flush_pending_save()
                expected = json.loads((legacy_root / 'sessions.json').read_text())
                persisted = json.loads((native / 'sessions.json').read_text())
                self.assertEqual(persisted, expected)
                self.assertEqual(list(persisted), list(expected))
            self.call(process, {'op': 'shutdown'})
            self.assertEqual(process.wait(timeout=5), 0)
            restarted = self.start_driver(native)
            self.assertEqual(self.call(restarted, {'op': 'snapshot'})['ok']['sessions'], expected)

    async def test_failed_write_retry_and_revision_conflict_keep_prior_state(self):
        with tempfile.TemporaryDirectory(prefix='native-registry-failure-') as directory:
            state = Path(directory)
            process = self.start_driver(state)
            first = self.call(process, {'op': 'insert_prepared', 'session': {'id': 'a', 'private': 'retained'}, 'save': 'durable'})
            revision = first['ok']['revision']
            original = (state / 'sessions.json').read_bytes()
            rejected = self.call(process, {'op': 'remove_record', 'id': 'a', 'expected_revision': revision - 1})
            self.assertEqual(rejected['error']['status'], 409)
            self.assertEqual((state / 'sessions.json').read_bytes(), original)
            (state / 'sessions.json').rename(state / 'preserved.json')
            (state / 'sessions.json').mkdir()
            failed = self.call(process, {'op': 'insert_prepared', 'session': {'id': 'b'}, 'save': 'durable'})
            self.assertEqual(failed['error']['status'], 500)
            self.assertEqual((state / 'preserved.json').read_bytes(), original)
            self.assertTrue(self.call(process, {'op': 'snapshot'})['ok']['last_write_failed'])
            (state / 'sessions.json').rmdir()
            self.assertIn('ok', self.call(process, {'op': 'flush', 'durable': True}))
            self.assertEqual(set(json.loads((state / 'sessions.json').read_text())), {'a', 'b'})

    async def test_real_staged_permissions_commit_and_reopen_without_intent(self):
        with tempfile.TemporaryDirectory(prefix='native-registry-transaction-') as directory:
            state=Path(directory);process=self.start_driver(state)
            self.assertIn('ok',self.call(process,{'op':'insert_prepared','session':{'id':'a','provider_jobs_access':'blocked'},'save':'durable'}))
            rejected=self.call(process,{'op':'grant_fixture','id':'a','access':'full'})
            self.assertEqual(rejected['error']['status'],400)
            self.assertEqual(self.call(process,{'op':'snapshot'})['ok']['sessions']['a']['provider_jobs_access'],'blocked')
            committed=self.call(process,{'op':'grant_fixture','id':'a','access':'full','transaction':True})
            self.assertIn('ok',committed)
            snapshot=self.call(process,{'op':'snapshot'})['ok']
            self.assertEqual(snapshot['sessions']['a']['provider_jobs_access'],'full')
            self.assertEqual(snapshot['revision'],snapshot['durable_revision'])
            self.assertFalse(snapshot['recovery_required'])
            self.assertFalse((state/'admin/session-transaction.json').exists())
            self.call(process,{'op':'shutdown'});self.assertEqual(process.wait(timeout=5),0)
            reopened=self.start_driver(state)
            self.assertEqual(self.call(reopened,{'op':'snapshot'})['ok']['sessions']['a']['provider_jobs_access'],'full')
