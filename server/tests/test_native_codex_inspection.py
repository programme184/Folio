"""Native metadata across real stdio, compared with maintained client policy."""
import os
import unittest

from codex_app_server import CodexAppServerProtocolError
from server.tests import test_native_codex_runtime as contract


@unittest.skipUnless(os.environ.get('AGENTSDOCK_NATIVE_CODEX_RUNTIME_DRIVER') and
                     os.environ.get('AGENTSDOCK_NATIVE_CODEX_FIXTURE'), 'native inspection harness not built')
class NativeCodexInspectionTests(unittest.IsolatedAsyncioTestCase):
    asyncSetUp = contract.NativeCodexRuntimeTests.asyncSetUp
    op = contract.NativeCodexRuntimeTests.op
    configure = contract.NativeCodexRuntimeTests.configure

    async def test_descendants_pages_preserve_fields_and_use_native_relationship_filter(self):
        rows = [{'id': 'child', 'parentThreadId': 'root', 'future': {'number': 2**100}},
                {'id': 'grandchild', 'parentThreadId': 'child'}]
        for page in ({'data': [rows[0]], 'nextCursor': 'next'}, {'data': [rows[1]], 'nextCursor': None}):
            await self.configure('thread/list', {'result': page})
        self.assertEqual(await self.op(op='descendants', thread='root', page_size=1),
                         await self.python.list_descendant_threads('root', page_size=1))
        calls = (await self.native.request('fixture/calls', {}))['calls']
        requests = [call['params'] for call in calls if call['method'] == 'thread/list']
        self.assertEqual(requests[0], {'ancestorThreadId': 'root', 'limit': 1, 'useStateDbOnly': True,
                         'sourceKinds': ['subAgent', 'subAgentReview', 'subAgentCompact', 'subAgentThreadSpawn', 'subAgentOther']})
        self.assertEqual(requests[1]['cursor'], 'next')

    async def test_permissions_pages_do_not_project_unknown_fields(self):
        for row, cursor in (({'id': 'read-only', 'allowed': True, 'description': None}, 'page'),
                            ({'id': 'future-profile', 'allowed': False, 'description': 'Locked', 'future': True}, None)):
            await self.configure('permissionProfile/list', {'result': {'data': [row], 'nextCursor': cursor}})
        self.assertEqual(await self.op(op='permission_profiles', cwd='/repo', page_size=1),
                         await self.python.list_permission_profiles(cwd='/repo', page_size=1))

    async def test_terminals_pages_integer_metrics_and_control_receipts(self):
        for number, cursor in ((1, 'page'), (2, None)):
            row = {'itemId': f'item{number}', 'processId': str(number), 'command': 'sleep 1', 'cwd': '/repo',
                   'osPid': 2**80, 'rssKb': None, 'cpuPercent': 1.25, 'future': {'retained': True}}
            await self.configure('thread/backgroundTerminals/list', {'result': {'data': [row], 'nextCursor': cursor}})
        self.assertEqual(await self.op(op='background_terminals', thread='thread', page_size=1),
                         await self.python.list_background_terminals('thread', page_size=1))
        for terminated in (True, False):
            await self.configure('thread/backgroundTerminals/terminate', {'result': {'terminated': terminated, 'future': True}})
            self.assertEqual(await self.op(op='terminal_terminate', thread='thread', process_id='1'),
                             await self.python.terminate_background_terminal('thread', '1'))
        await self.configure('thread/backgroundTerminals/clean', {'result': {'future': True}})
        self.assertIsNone(await self.op(op='terminal_clean', thread='thread'))
        self.assertIsNone(await self.python.clean_background_terminals('thread'))

    async def test_turn_history_filters_non_objects_preserving_summary_and_order(self):
        rows = [{'id': 'turn2', 'status': 'completed', 'future': 2**100}, None, 'bad', {'id': 'turn1', 'items': []}]
        await self.configure('thread/turns/list', {'result': {'data': rows, 'nextCursor': 'not-followed'}})
        self.assertEqual(await self.op(op='turns_list', thread='root', limit=1, items_view='summary'),
                         await self.python.list_turns('root', limit=1, items_view='summary'))

    async def test_invalid_data_repeated_cursor_and_bad_terminal_metrics_fail_closed(self):
        for method, operation, reference in (
                ('thread/list', {'op': 'descendants', 'thread': 'root'}, lambda: self.python.list_descendant_threads('root')),
                ('permissionProfile/list', {'op': 'permission_profiles'}, lambda: self.python.list_permission_profiles()),
                ('thread/backgroundTerminals/list', {'op': 'background_terminals', 'thread': 'root'}, lambda: self.python.list_background_terminals('root'))):
            for page in ({'data': {}}, {'data': [None]}, {'data': [], 'nextCursor': 1}):
                with self.subTest(method=method, page=page):
                    await self.configure(method, {'result': page})
                    result = await self.native.op(operation)
                    self.assertEqual(result['kind'], 'Protocol')
                    with self.assertRaises(CodexAppServerProtocolError):
                        await reference()
            for _ in range(2):
                await self.configure(method, {'result': {'data': [], 'nextCursor': 'same'}})
            self.assertEqual((await self.native.op(operation))['kind'], 'Protocol')
            with self.assertRaises(CodexAppServerProtocolError):
                await reference()
        valid = {'itemId': 'item', 'processId': 'p', 'command': 'c', 'cwd': '/repo'}
        for field, value in (('rssKb', True), ('osPid', 1.5), ('cpuPercent', 'bad'), ('command', None)):
            await self.configure('thread/backgroundTerminals/list', {'result': {'data': [{**valid, field: value}]}})
            self.assertEqual((await self.native.op({'op': 'background_terminals', 'thread': 'root'}))['kind'], 'Protocol')
            with self.assertRaises(CodexAppServerProtocolError):
                await self.python.list_background_terminals('root')

    async def test_native_loaded_pages_and_archive_are_distinct_from_unsubscribe(self):
        for page in ({'data': ['parent'], 'nextCursor': 'page'}, {'data': ['child'], 'nextCursor': None}):
            await self.configure('thread/loaded/list', {'result': page})
        self.assertEqual(await self.op(op='loaded_list'), ['parent', 'child'])
        await self.op(op='thread_resume', thread='parent')
        await self.configure('thread/archive', {'result': {'future': True}})
        await self.op(op='thread_archive', thread='parent')
        self.assertFalse(await self.op(op='loaded', thread='parent'))
        await self.configure('thread/unarchive', {'result': {'thread': {'id': 'parent'}}})
        await self.op(op='thread_unarchive', thread='parent')
        calls = (await self.native.request('fixture/calls', {}))['calls']
        self.assertEqual([call['method'] for call in calls][-2:], ['thread/archive', 'thread/unarchive'])

    async def test_archive_acknowledgement_cannot_clear_a_later_resume(self):
        await self.op(op='thread_resume', thread='parent')
        await self.op(op='subscribe', name='archive-events')
        await self.configure('thread/archive', {'result': {}, 'delay_ms': 100,
                            'events': [{'method': 'fixture/archive/received', 'params': {'threadId': 'parent'}}]})
        await self.op(op='archive_begin', thread='parent', name='archive')
        observed = await self.op(op='next_notification', name='archive-events')
        self.assertEqual(observed['notification']['method'], 'fixture/archive/received')
        await self.op(op='thread_resume', thread='parent')
        await self.op(op='archive_finish', name='archive')
        self.assertTrue(await self.op(op='loaded', thread='parent'))

    async def test_invalid_inputs_and_control_receipts_do_not_claim_success(self):
        for operation, reference in (
                ({'op': 'descendants', 'thread': 'root', 'page_size': 0}, lambda: self.python.list_descendant_threads('root', page_size=0)),
                ({'op': 'permission_profiles', 'page_size': 0}, lambda: self.python.list_permission_profiles(page_size=0)),
                ({'op': 'background_terminals', 'thread': 'root', 'page_size': 0}, lambda: self.python.list_background_terminals('root', page_size=0)),
                ({'op': 'terminal_terminate', 'thread': 'root', 'process_id': ' '}, lambda: self.python.terminate_background_terminal('root', ' '))):
            result = await self.native.op(operation)
            self.assertEqual(result['kind'], 'Protocol')
            self.assertFalse(result['request_sent'])
            with self.assertRaises(ValueError):
                await reference()
        for receipt in ({'terminated': 1}, {'terminated': 'yes'}, {}, False):
            await self.configure('thread/backgroundTerminals/terminate', {'result': receipt})
            self.assertEqual((await self.native.op({'op': 'terminal_terminate', 'thread': 'root', 'process_id': '1'}))['kind'], 'Protocol')
            with self.assertRaises(CodexAppServerProtocolError):
                await self.python.terminate_background_terminal('root', '1')

    async def test_observed_page_remains_negative_fork_evidence_after_later_page_fails(self):
        for page in ({'data': [{'id': 'already-known'}], 'nextCursor': 'next'}, {'data': 'invalid'}):
            await self.configure('thread/list', {'result': page})
        self.assertEqual((await self.native.op({'op': 'descendants', 'thread': 'root'}))['kind'], 'Protocol')
        with self.assertRaises(CodexAppServerProtocolError):
            await self.python.list_descendant_threads('root')
        self.assertIn('already-known', self.python._known_thread_ids)
        await self.configure('thread/fork', {'result': {'thread': {'id': 'already-known', 'forkedFromId': 'root'}}})
        result = await self.op(op='thread_fork', thread='root', params={})
        self.assertIn('fork_failure', result)
        calls = (await self.native.request('fixture/calls', {}))['calls']
        self.assertFalse(any(call['method'] == 'thread/delete' and call['params']['threadId'] == 'already-known' for call in calls))
