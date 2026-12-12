"""Owned native restoration through real stdio/storage, plus legacy differential.

The deterministic SDK peer is not a live provider or UI acceptance test.
"""
import ast
import asyncio
import copy
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import AsyncMock
from contextlib import suppress

from codex_app_server import CodexAppServerRequestError
from server.tests.manual_native_codex_transport import Driver

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_WRITERS_DRIVER')
FIXTURE = os.environ.get('AGENTSDOCK_NATIVE_CODEX_FIXTURE')
FIELD = '_codex_provider_unarchive_pending'
TREE = '_codex_provider_restore_tree'
REJECT = {'error': {'code': -32600, 'message': 'already restored'}}


@unittest.skipUnless(DRIVER and FIXTURE, 'native writers driver/peer not built')
class NativeWritersTests(unittest.IsolatedAsyncioTestCase):
    async def start(self, root, row=None, **options):
        root.mkdir(mode=0o700, exist_ok=True)
        (root / '.native-writers-fixture').touch(mode=0o600)
        if row is not None:
            (root / 'sessions.json').write_text(json.dumps({'chat': row}))
        (root / 'sessions').mkdir(exist_ok=True)
        client = await Driver.start(Path(DRIVER), Path(FIXTURE), root,
            {'PATH': '/nonexistent', 'HOME': str(root), 'AGENTSDOCK_CODEX_RPC_FIXTURE': '1'},
            options={'state': str(root), 'rollout_root': str(root / 'sessions'), 'archived_rollout_root': str(root / 'archived_sessions'), 'timeout_ms': 200, **options})
        self.addAsyncCleanup(client.close)
        return client

    def row(self, **extra):
        return {'id': 'chat', 'backend': 'codex', 'session_id': 'parent', 'title': 'retain',
                'history': [{'content': 'keep', 'unknown': 2**100}],
                '_codex_provider_pending': {'model': 'replacement'}, **extra}

    async def plan(self, client, method, **plan):
        await client.request('fixture/configure', {'method': method, 'plan': plan})

    async def tree(self, client, ids=('child', 'child', 'sibling')):
        await self.plan(client, 'thread/list', result={'data': [{'id': i} for i in ids], 'nextCursor': None})

    @staticmethod
    def descendant(native, parent):
        return {'id': native, 'source': {'subAgent': {'thread_spawn': {'parent_thread_id': parent}}}}

    async def mixed_tree(self, client):
        await self.plan(client, 'thread/list', result={'data': [self.descendant('grandchild', 'child')], 'nextCursor': None})
        await self.plan(client, 'thread/list', result={'data': [self.descendant('child', 'parent')], 'nextCursor': None})

    async def calls(self, client):
        return (await client.request('fixture/calls', {}))['calls']

    async def row_after(self, client):
        return (await client.op({'op': 'sessions'}))['result']['chat']

    async def reference(self, root, row, ids):
        source = Path(__file__).parents[1] / 'agent_server.py'
        names = {'session_codex_thread_id', 'release_codex_provider_writers'}
        nodes = [n for n in ast.parse(source.read_text()).body if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.name in names]
        store = SimpleNamespace(sessions={'chat': copy.deepcopy(row)}, _lock=asyncio.Lock(), save=AsyncMock())
        manager = SimpleNamespace(request=AsyncMock(return_value={}), list_descendant_threads=AsyncMock(return_value=[{'id': i} for i in ids]))
        scope = {'STORE': store, 'Any': object, 'DEFAULT_BACKEND': 'codex', 'BACKEND_CODEX': 'codex',
                 'CodexAppServerManager': object, 'CodexAppServerRequestError': CodexAppServerRequestError,
                 'CODEX_SESSIONS_ROOT': root / 'sessions', 'Path': Path, 'asyncio': asyncio, 'suppress': suppress}
        exec(compile(ast.Module(body=nodes, type_ignores=[]), str(source), 'exec'), scope)
        await scope['release_codex_provider_writers'](manager, 'chat', ['parent'])
        return store.sessions['chat'], [(c.args[0], c.args[1]['threadId']) for c in manager.request.await_args_list]

    async def test_tree_matches_maintained_function_and_restores_only_snapshot(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            row = self.row()
            expected, rpc = await self.reference(root, row, ['child', 'child', 'sibling'])
            client = await self.start(root, row)
            await self.tree(client)
            self.assertEqual((await client.op({'op': 'release', 'owned': ['parent']}))['result'], {'released': True, 'restored': 3})
            self.assertEqual(await self.row_after(client), expected)
            calls = await self.calls(client)
            self.assertEqual([(c['method'], c['params']['threadId']) for c in calls if c['method'] in ('thread/archive', 'thread/unarchive')], rpc)
            params = calls[0]['params']
            self.assertEqual(params['ancestorThreadId'], 'parent')
            self.assertTrue(params['useStateDbOnly'])
            self.assertNotIn('already-archived', [c['params'].get('threadId') for c in calls])

    async def test_cancel_and_caller_loss_join_required_restoration(self):
        for op in ('cancel', 'drop'):
            with self.subTest(op=op), tempfile.TemporaryDirectory() as d:
                client = await self.start(Path(d), self.row())
                await self.tree(client)
                await self.plan(client, 'thread/archive', delay_ms=40)
                self.assertIn('result', await client.op({'op': op, 'owned': ['parent']}))
                self.assertNotIn(FIELD, await self.row_after(client))
                self.assertEqual([c['params']['threadId'] for c in await self.calls(client) if c['method'] == 'thread/unarchive'], ['parent', 'child', 'sibling'])

    async def test_one_failed_child_does_not_skip_remaining_and_retry_is_durable(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            client = await self.start(root, self.row())
            await self.tree(client)
            await self.plan(client, 'thread/unarchive', result={})
            await self.plan(client, 'thread/unarchive', no_response=True)
            result = await client.op({'op': 'release', 'owned': ['parent']})
            self.assertIn('error', result)
            self.assertEqual((await self.row_after(client))[FIELD], ['child'])
            self.assertEqual([c['params']['threadId'] for c in await self.calls(client) if c['method'] == 'thread/unarchive'], ['parent', 'child', 'sibling'])
            await client.close()
            recovered = await self.start(root)
            self.assertEqual((await recovered.op({'op': 'release'}))['result'], {'released': False})
            self.assertNotIn(FIELD, await self.row_after(recovered))
            self.assertEqual([c['method'] for c in await self.calls(recovered)], ['thread/unarchive'])

    async def test_failed_parent_barrier_retains_child_even_after_child_success(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.start(Path(d), self.row())
            await self.tree(client, ['child'])
            await self.plan(client, 'thread/archive', no_response=True)
            await self.plan(client, 'thread/unarchive', no_response=True)
            self.assertIn('error', await client.op({'op': 'release', 'owned': ['parent']}))
            self.assertEqual((await self.row_after(client))[FIELD], ['parent', 'child'])

    async def test_archive_failure_restores_every_recorded_thread(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.start(Path(d), self.row())
            await self.tree(client)
            await self.plan(client, 'thread/archive', **REJECT)
            self.assertIn('error', await client.op({'op': 'release', 'owned': ['parent']}))
            self.assertNotIn(FIELD, await self.row_after(client))
            self.assertEqual(len([c for c in await self.calls(client) if c['method'] == 'thread/unarchive']), 3)

    async def test_unowned_chat_and_corrupt_marker_do_not_archive(self):
        for row in (self.row(), self.row(**{FIELD: {'bad': 'value'}})):
            with tempfile.TemporaryDirectory() as d:
                client = await self.start(Path(d), row)
                result = await client.op({'op': 'release'})
                self.assertEqual('error' in result, FIELD in row)
                self.assertEqual(await self.calls(client), [])
                self.assertEqual(await self.row_after(client), row)

    async def test_sdk_wait_does_not_hold_registry_and_changed_identity_keeps_evidence(self):
        for identity_changed in (False, True):
            with self.subTest(identity_changed=identity_changed), tempfile.TemporaryDirectory() as d:
                client = await self.start(Path(d), self.row(), timeout_ms=1500)
                await self.tree(client, ['child'])
                await self.plan(client, 'thread/archive', delay_ms=500)
                self.assertIn('result', await client.op({'op': 'begin', 'owned': ['parent']}))
                # Wait for the SDK archive request, not an arbitrary sleep;
                # then mutate the real registry while that response is gated.
                for _ in range(100):
                    calls = await self.calls(client)
                    if any(c['method'] == 'thread/archive' for c in calls): break
                    await asyncio.sleep(.005)
                else: self.fail('archive was not admitted')
                row = await self.row_after(client)
                self.assertEqual(row[FIELD], ['parent', 'child'])
                row['title'] = 'Concurrent user edit'
                row['_codex_provider_pending'] = {'model': 'newer user choice'}
                if identity_changed: row['session_id'] = 'foreign-native-thread'
                await client.op({'op': 'seed', 'row': row})
                result = await client.op({'op': 'wait'})
                after = await self.row_after(client)
                self.assertEqual(after['title'], row['title'])
                self.assertEqual(after['_codex_provider_pending'], row['_codex_provider_pending'])
                self.assertEqual('error' in result, identity_changed)
                self.assertEqual(FIELD in after, identity_changed)

    async def test_second_admission_cannot_own_same_chat(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.start(Path(d), self.row(), timeout_ms=1500)
            await self.tree(client, ['child'])
            await self.plan(client, 'thread/archive', delay_ms=300)
            await client.op({'op': 'begin', 'owned': ['parent']})
            second = await client.op({'op': 'release', 'owned': ['parent']})
            self.assertEqual(second['error']['status'], 409)
            self.assertIn('result', await client.op({'op': 'wait'}))
            self.assertEqual(len([c for c in await self.calls(client) if c['method'] == 'thread/archive']), 1)

    async def test_mixed_tree_applies_original_state_in_ancestor_order(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.start(Path(d), self.row())
            await self.mixed_tree(client)
            self.assertEqual((await client.op({'op': 'release', 'owned': ['parent']}))['result'], {'released': True, 'restored': 2})
            self.assertEqual([(c['method'], c['params']['threadId']) for c in await self.calls(client) if c['method'] in ('thread/archive', 'thread/unarchive')],
                [('thread/archive', 'parent'), ('thread/unarchive', 'parent'), ('thread/archive', 'child'), ('thread/unarchive', 'grandchild')])
            row = await self.row_after(client)
            self.assertNotIn(FIELD, row); self.assertNotIn(TREE, row)

    async def test_failed_negative_selection_retains_full_tree_and_replays(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            client = await self.start(root, self.row())
            await self.mixed_tree(client)
            await self.plan(client, 'thread/archive', result={})
            await self.plan(client, 'thread/archive', no_response=True)
            self.assertIn('error', await client.op({'op': 'release', 'owned': ['parent']}))
            row = await self.row_after(client)
            self.assertEqual(row[FIELD], ['parent', 'grandchild'])
            self.assertEqual([s['id'] for s in row[TREE]['steps']], ['parent', 'child', 'grandchild'])
            # The maintained Python host must refuse partial replay without a
            # wheel, before unarchive or publishing a replacement binding.
            source = Path(__file__).parents[1] / 'agent_server.py'
            names = {'release_codex_provider_writers', 'session_codex_thread_id', 'apply_codex_provider_when_idle'}
            nodes = [n for n in ast.parse(source.read_text()).body if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.name in names]
            store = SimpleNamespace(sessions={'chat': row}, _lock=asyncio.Lock(), save=AsyncMock())
            scope = {'STORE': store, 'Any': object, 'CodexAppServerManager': object}
            exec(compile(ast.Module(body=nodes, type_ignores=[]), str(source), 'exec'), scope)
            with self.assertRaisesRegex(RuntimeError, 'tree restoration'):
                await scope['release_codex_provider_writers'](object(), 'chat', ['parent'])
            with self.assertRaisesRegex(RuntimeError, 'tree restoration'):
                await scope['apply_codex_provider_when_idle']('chat')
            store.save.assert_not_called()
            await client.close()
            replacement = await self.start(root)
            self.assertEqual((await replacement.op({'op': 'release'}))['result'], {'released': True, 'restored': 2})
            self.assertEqual([(c['method'], c['params']['threadId']) for c in await self.calls(replacement)],
                [('thread/unarchive', 'parent'), ('thread/archive', 'child'), ('thread/unarchive', 'grandchild')])
            self.assertNotIn(TREE, await self.row_after(replacement))

    async def test_unverified_tree_ancestry_refuses_before_archive(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.start(Path(d), self.row())
            await self.plan(client, 'thread/list', result={'data': [self.descendant('child', 'unknown')], 'nextCursor': None})
            await self.plan(client, 'thread/list', result={'data': [self.descendant('archived', 'parent')], 'nextCursor': None})
            self.assertIn('error', await client.op({'op': 'release', 'owned': ['parent']}))
            self.assertEqual([c['method'] for c in await self.calls(client)], ['thread/list', 'thread/list'])
            self.assertNotIn(FIELD, await self.row_after(client))

    async def test_tree_crash_replays_whole_original_state(self):
        for stage in ('Prepared', 'Archived', 'Restored'):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory() as d:
                root = Path(d)
                client = await self.start(root, self.row(), pause=stage)
                await self.mixed_tree(client)
                self.assertEqual(await client.op({'op': 'release', 'owned': ['parent']}), {'stage': stage, 'thread': 'parent'})
                client.process.kill(); await client.close()
                row = json.loads((root / 'sessions.json').read_text())['chat']
                self.assertEqual(row[FIELD], ['parent', 'grandchild'])
                self.assertIn(TREE, row)
                replacement = await self.start(root)
                self.assertIn('result', await replacement.op({'op': 'release'}))
                self.assertNotIn(TREE, await self.row_after(replacement))

    async def test_corrupt_tree_metadata_cannot_make_native_requests(self):
        row = self.row(**{FIELD: ['parent'], TREE: {'version': 1, 'parent': 'parent', 'steps': [
            {'id': 'parent', 'parent': None, 'archived': False}, {'id': 'foreign', 'parent': 'unknown', 'archived': True}]}})
        with tempfile.TemporaryDirectory() as d:
            client = await self.start(Path(d), row)
            self.assertIn('error', await client.op({'op': 'release'}))
            self.assertEqual(await self.calls(client), [])
            self.assertEqual(await self.row_after(client), row)

    async def test_rearchive_rejection_requires_archived_file_and_unloaded_native_owner(self):
        tree = {'version': 1, 'parent': 'parent', 'steps': [
            {'id': 'parent', 'parent': None, 'archived': False}, {'id': 'child', 'parent': 'parent', 'archived': True}]}
        for mode in ('valid', 'loaded', 'outside', 'missing'):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as d:
                root = Path(d)
                client = await self.start(root, self.row(**{FIELD: ['parent'], TREE: tree}))
                archived = root / 'archived_sessions'; archived.mkdir()
                path = (root / 'outside' if mode == 'outside' else archived / 'rollout.jsonl')
                if mode != 'missing': path.write_text('archived native rollout')
                await self.plan(client, 'thread/archive', **REJECT)
                await self.plan(client, 'thread/read', result={'thread': {'id': 'child', 'path': str(path)}})
                await self.plan(client, 'thread/loaded/list', result={'data': ['child'] if mode == 'loaded' else [], 'nextCursor': None})
                result = await client.op({'op': 'release'})
                self.assertEqual('result' in result, mode == 'valid', result)
                self.assertEqual(TREE in await self.row_after(client), mode != 'valid')

    async def test_rejected_restore_requires_relationship_terminal_and_safe_file(self):
        for mode in ('valid', 'foreign', 'active', 'archived', 'outside', 'missing', 'wrong-id'):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as d:
                root = Path(d)
                row = self.row(**{FIELD: ['child', 'child']})
                client = await self.start(root, row)
                path = root / 'sessions' / 'rollout.jsonl'
                if mode == 'archived':
                    path = root / 'sessions' / 'archived_sessions' / 'rollout.jsonl'
                elif mode == 'outside':
                    path = root / 'outside.jsonl'
                path.parent.mkdir(exist_ok=True)
                if mode != 'missing': path.write_text('native rollout')
                await self.plan(client, 'thread/unarchive', **REJECT)
                await self.tree(client, [] if mode == 'foreign' else ['child'])
                await self.plan(client, 'thread/read', result={'thread': {'id': 'other' if mode == 'wrong-id' else 'child', 'path': str(path)}})
                await self.plan(client, 'thread/turns/list', result={'data': [{'id': 'turn', 'status': 'inProgress' if mode == 'active' else 'completed'}]})
                result = await client.op({'op': 'release'})
                self.assertEqual('result' in result, mode == 'valid', result)
                self.assertEqual(FIELD in await self.row_after(client), mode != 'valid')
                self.assertFalse(any(c['method'] == 'thread/archive' for c in await self.calls(client)))

    async def test_recovery_parent_first_and_failure_retains_unattempted_children(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.start(Path(d), self.row(**{FIELD: ['child', 'parent']}))
            await self.plan(client, 'thread/unarchive', no_response=True)
            self.assertIn('error', await client.op({'op': 'release'}))
            self.assertEqual([c['params']['threadId'] for c in await self.calls(client)], ['parent'])
            self.assertEqual((await self.row_after(client))[FIELD], ['child', 'parent'])

    async def test_killed_host_keeps_exact_durable_restoration_stage(self):
        for stage, pending in (('Prepared', ['parent', 'child']), ('Archived', ['parent', 'child']), ('Restored', ['child'])):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory() as d:
                root = Path(d)
                pid = root / 'sdk.pid'
                client = await self.start(root, self.row(), pause=stage,
                    environment={'PATH': '/nonexistent', 'HOME': str(root), 'AGENTSDOCK_CODEX_RPC_FIXTURE': '1', 'AGENTSDOCK_CODEX_RPC_PID_FILE': str(pid)})
                await self.tree(client, ['child'])
                receipt = await client.op({'op': 'release', 'owned': ['parent']})
                self.assertEqual(receipt, {'stage': stage, 'thread': 'parent'})
                client.process.kill(); await client.close()
                # A replacement runtime needs old generation retirement. The
                # deterministic peer also observes EOF; verify its exact PID.
                if pid.exists():
                    old_pid = int(pid.read_text())
                    for _ in range(100):
                        stat = Path(f'/proc/{old_pid}/stat')
                        if not stat.exists() or stat.read_text().rsplit(')',1)[1].split()[0] == 'Z': break
                        await asyncio.sleep(.01)
                    else: self.fail('old fixture SDK still alive')
                self.assertEqual(json.loads((root / 'sessions.json').read_text())['chat'][FIELD], pending)
                replacement = await self.start(root)
                if 'parent' in pending: await self.tree(replacement, ['child'])
                self.assertIn('result', await replacement.op({'op': 'release'}))
                self.assertNotIn(FIELD, await self.row_after(replacement))
