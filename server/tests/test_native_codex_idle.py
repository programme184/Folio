"""Native idle admission over real stdio, durable storage and owned leases.

A protocol peer is used for faults; this does not accept the public app/UI.
"""
import asyncio
import json
import os
from pathlib import Path
import tempfile
import unittest

from server.tests import test_native_codex_writers as writers_fixture


@unittest.skipUnless(writers_fixture.DRIVER and writers_fixture.FIXTURE, 'native idle fixture not built')
class NativeIdleTests(unittest.IsolatedAsyncioTestCase):
    start = writers_fixture.NativeWritersTests.start
    row = writers_fixture.NativeWritersTests.row
    plan = writers_fixture.NativeWritersTests.plan
    calls = writers_fixture.NativeWritersTests.calls
    row_after = writers_fixture.NativeWritersTests.row_after

    async def metadata_entered(self, client):
        for _ in range(100):
            if 'parent' in (await client.op({'op': 'workload'}))['result']['pending']: return
            await asyncio.sleep(.005)
        self.fail('native metadata request was not observed')

    async def prepare(self, root, *, other=False, **options):
        row = self.row()
        client = await self.start(root, row, timeout_ms=1200, **options)
        if other:
            await client.op({'op': 'seed', 'row': {'id': 'other', 'backend': 'codex', 'session_id': 'other-thread'}})
        await self.plan(client, 'thread/resume', events=[{'method': 'thread/started', 'params': {'thread': {'id': 'parent'}}}])
        await client.request('thread/resume', {'threadId': 'parent'})
        await self.plan(client, 'thread/loaded/list', result={'data': ['parent'], 'nextCursor': None})
        return client

    async def test_idle_joins_metadata_unsubscribe_restore_and_binding_commit(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            client = await self.prepare(root)
            result = await client.op({'op': 'handoff'})
            self.assertEqual(result['result'], {'applied': True, 'id': 'chat'})
            row = await self.row_after(client)
            self.assertEqual(row['model'], 'replacement')
            self.assertNotIn('_codex_provider_pending', row)
            methods = [c['method'] for c in await self.calls(client)]
            self.assertLess(methods.index('thread/goal/get'), methods.index('thread/unsubscribe'))
            self.assertLess(methods.index('thread/unsubscribe'), methods.index('thread/archive'))
            self.assertEqual(methods[-1], 'thread/unarchive')
            self.assertEqual((await client.op({'op': 'borrow', 'id': 'chat'}))['error']['status'], 409)
            self.assertIn('result', await client.op({'op': 'borrow', 'id': 'other'}))

    async def test_borrower_gap_and_all_owned_work_kinds_block_without_rpc(self):
        for kind in ('request', 'turn', 'maintenance', 'approval', 'side_chat', 'subagent', 'callback', 'pinned', 'interactive'):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as d:
                client = await self.prepare(Path(d))
                before = len(await self.calls(client))
                await client.op({'op': 'borrow', 'id': 'chat', 'kind': kind})
                self.assertEqual((await client.op({'op': 'handoff'}))['error']['status'], 409)
                self.assertEqual(len(await self.calls(client)), before)
                await client.op({'op': 'unborrow'})
                self.assertTrue((await client.op({'op': 'handoff'}))['result']['applied'])

    async def test_other_chat_borrower_isolated_but_unknown_scope_blocks_generation(self):
        for owner, allowed in (('other', True), (None, False)):
            with self.subTest(owner=owner), tempfile.TemporaryDirectory() as d:
                client = await self.prepare(Path(d), other=True)
                await client.op({'op': 'borrow', 'id': owner})
                result = await client.op({'op': 'handoff'})
                self.assertEqual('result' in result, allowed)
                if allowed: self.assertTrue(result['result']['applied'])

    async def test_only_same_generation_same_chat_request_caller_is_exempt(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d))
            await client.op({'op': 'borrow', 'id': 'chat'})
            self.assertTrue((await client.op({'op': 'handoff', 'caller': 'caller'}))['result']['applied'])
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d))
            await client.op({'op': 'borrow', 'id': 'chat', 'kind': 'approval'})
            self.assertIn('error', await client.op({'op': 'handoff', 'caller': 'caller'}))

    async def test_delivered_cancelled_request_retains_ambiguity_until_real_response(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d))
            await self.plan(client, 'thread/read', delay_ms=300)
            await client.op({'op': 'pending_begin', 'method': 'thread/read', 'params': {'threadId': 'parent'}})
            for _ in range(100):
                if any(c['method'] == 'thread/read' for c in await self.calls(client)): break
                await asyncio.sleep(.005)
            else: self.fail('request never reached peer')
            await client.op({'op': 'pending_drop'})
            self.assertEqual((await client.op({'op': 'workload'}))['result']['ambiguous'], ['parent'])
            result = (await client.op({'op': 'handoff'}))['result']
            self.assertEqual(result, {'applied': False, 'reason': 'runtime_borrowers'})
            for _ in range(100):
                if not (await client.op({'op': 'workload'}))['result']['ambiguous']: break
                await asyncio.sleep(.005)
            else: self.fail('real response did not settle ambiguity')
            self.assertTrue((await client.op({'op': 'handoff'}))['result']['applied'])

    async def test_known_other_chat_rpc_does_not_strand_idle_chat(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d), other=True)
            await self.plan(client, 'thread/read', delay_ms=300)
            await client.op({'op': 'pending_begin', 'method': 'thread/read', 'params': {'threadId': 'other-thread'}})
            self.assertTrue((await client.op({'op': 'handoff'}))['result']['applied'])
            self.assertIn('result', await client.op({'op': 'pending_wait'}))

    async def test_goal_terminal_and_metadata_failure_defer_without_unsubscribe(self):
        for mode, reason in (('goal', 'native_goal_active'), ('terminal', 'background_terminals'), ('failure', 'goal_state_unavailable')):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as d:
                client = await self.prepare(Path(d))
                if mode == 'goal':
                    await client.request('thread/goal/set', {'threadId': 'parent', 'objective': 'keep', 'status': 'active'})
                elif mode == 'terminal':
                    await self.plan(client, 'thread/backgroundTerminals/list', result={'data': [{'processId': 'p', 'itemId': 'i', 'command': 'sleep', 'cwd': '/tmp'}], 'nextCursor': None})
                else:
                    await self.plan(client, 'thread/goal/get', error={'code': -32000, 'message': 'metadata unavailable'})
                result = (await client.op({'op': 'handoff'}))['result']
                self.assertEqual(result, {'applied': False, 'reason': reason})
                self.assertFalse(any(c['method'] in ('thread/unsubscribe', 'thread/archive') for c in await self.calls(client)))
                self.assertIn('_codex_provider_pending', await self.row_after(client))

    async def test_active_native_turn_and_goal_events_block_without_application_turn_handle(self):
        for method, params, expected in (
            ('turn/started', {'threadId': 'parent', 'turn': {'id': 'native-auto'}}, 'native_thread_in_use'),
            ('thread/goal/updated', {'threadId': 'parent', 'goal': {'status': 'active'}}, 'native_goal_active')):
            with self.subTest(method=method), tempfile.TemporaryDirectory() as d:
                client = await self.prepare(Path(d))
                await self.plan(client, 'thread/read', events=[{'method': method, 'params': params}])
                await client.request('thread/read', {'threadId': 'parent'})
                self.assertEqual((await client.op({'op': 'handoff'}))['result']['reason'], expected)

    async def test_native_request_arriving_during_metadata_retains_owner(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d))
            await self.plan(client, 'thread/goal/get', delay_ms=300)
            await client.op({'op': 'begin_handoff'})
            await self.metadata_entered(client)
            # Gate excludes late application borrowers while native state is
            # checked again after each metadata await.
            self.assertIn('error', await client.op({'op': 'borrow', 'id': 'chat'}))
            self.assertIn('result', await client.op({'op': 'borrow', 'id': 'other'}))
            await self.plan(client, 'thread/read', no_response=True)
            await client.op({'op': 'pending_begin', 'method': 'thread/read', 'params': {'threadId': 'parent'}})
            self.assertEqual((await client.op({'op': 'wait_handoff'}))['result']['reason'], 'runtime_borrowers')
            self.assertFalse(any(c['method'] == 'thread/unsubscribe' for c in await self.calls(client)))

    async def test_changed_native_identity_never_publishes_an_unreleased_successor(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d))
            await self.plan(client, 'thread/goal/get', delay_ms=300)
            await client.op({'op': 'begin_handoff'})
            await self.metadata_entered(client)
            row = await self.row_after(client); row['session_id'] = 'foreign'; row['title'] = 'user edit'
            await client.op({'op': 'seed', 'row': row})
            self.assertEqual((await client.op({'op': 'wait_handoff'}))['result']['reason'], 'native_identity_changed')
            self.assertEqual((await self.row_after(client))['title'], 'user edit')
            self.assertFalse(any(c['method'] == 'thread/archive' for c in await self.calls(client)))

    async def test_ambiguous_native_root_alias_is_not_single_chat_authority(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d))
            await client.op({'op': 'seed', 'row': {'id': 'alias', 'backend': 'codex', 'session_id': 'parent'}})
            self.assertEqual((await client.op({'op': 'handoff'}))['result']['reason'], 'native_thread_alias')
            self.assertEqual((await self.row_after(client))['session_id'], 'parent')

    async def test_cancelled_handoff_finishes_admitted_restoration_and_commit(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d))
            await self.plan(client, 'thread/archive', delay_ms=60)
            self.assertTrue((await client.op({'op': 'cancel_handoff'}))['result']['applied'])
            self.assertNotIn('_codex_provider_unarchive_pending', await self.row_after(client))

    async def test_unknown_scope_rpc_blocks_all_chats(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d), other=True)
            await self.plan(client, 'thread/list', delay_ms=300)
            await client.op({'op': 'pending_begin', 'method': 'thread/list', 'params': {}})
            self.assertEqual((await client.op({'op': 'handoff'}))['result']['reason'], 'runtime_borrowers')

    async def test_ambiguous_delivery_uses_capacity_until_response_and_notifies_settlement(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d), pending_limit=1)
            await self.plan(client, 'thread/read', delay_ms=300)
            await client.op({'op': 'pending_begin', 'method': 'thread/read', 'params': {'threadId': 'parent'}})
            for _ in range(100):
                if (await client.op({'op': 'pending_delivery'}))['result'] == 'Sent': break
                await asyncio.sleep(.005)
            else: self.fail('no actual pipe delivery')
            await client.op({'op': 'pending_drop'})
            await client.op({'op': 'activity_watch'})
            self.assertEqual((await client.op({'op': 'pending_begin', 'name': 'next', 'method': 'thread/read', 'params': {'threadId': 'parent'}}))['error']['kind'], 'Capacity')
            for _ in range(100):
                if not (await client.op({'op': 'workload'}))['result']['ambiguous']: break
                await asyncio.sleep(.005)
            else: self.fail('native response did not release capacity')
            self.assertTrue((await client.op({'op': 'activity_changed'}))['result'])
            self.assertIn('result', await client.op({'op': 'pending_begin', 'name': 'next', 'method': 'thread/read', 'params': {'threadId': 'parent'}}))
            await client.op({'op': 'pending_wait', 'name': 'next'})

    async def test_denied_unsent_request_does_not_become_ambiguous(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d))
            await client.op({'op': 'pending_begin', 'method': 'thread/read', 'params': {'threadId': 'parent'}, 'deny': True})
            await client.op({'op': 'pending_drop'})
            self.assertEqual((await client.op({'op': 'workload'}))['result']['ambiguous'], [])
            self.assertFalse(any(c['method'] == 'thread/read' for c in await self.calls(client)))

    async def test_native_server_request_ownership_is_scoped_and_held_through_reply(self):
        for owner, allowed in (('parent', False), ('other-thread', True)):
            with self.subTest(owner=owner), tempfile.TemporaryDirectory() as d:
                client = await self.prepare(Path(d), other=True, forward_requests=True)
                await self.plan(client, 'thread/read', events=[{'id': 'native-input', 'method': 'item/tool/requestUserInput', 'params': {'threadId': owner}}])
                await client.request('thread/read', {'threadId': owner})
                self.assertEqual((await client.op({'op': 'workload'}))['result']['inbound'], 1)
                result = (await client.op({'op': 'handoff'}))['result']
                self.assertEqual(result['applied'], allowed)
                await client.op({'op': 'server_decline'})
                if not allowed:
                    self.assertTrue((await client.op({'op': 'handoff'}))['result']['applied'])

    async def test_foreign_row_scope_cannot_release_normal_generation_writer(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d))
            row = await self.row_after(client)
            row.update(codex_provider='custom', codex_provider_revision='b' * 32, codex_provider_binding='a' * 64)
            await client.op({'op': 'seed', 'row': row})
            self.assertEqual((await client.op({'op': 'handoff'}))['result']['reason'], 'provider_scope_changed')
            self.assertEqual([c['method'] for c in await self.calls(client)], ['thread/resume'])

    async def test_borrower_completion_has_an_event_wakeup(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d))
            await client.op({'op': 'borrow', 'id': 'chat'})
            await client.op({'op': 'borrow_watch'})
            await client.op({'op': 'unborrow'})
            self.assertTrue((await client.op({'op': 'borrow_changed'}))['result'])

    async def test_legacy_rows_respect_configured_default_backend(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d), default_backend='claude')
            row = await self.row_after(client); row.pop('backend')
            await client.op({'op': 'seed', 'row': row, 'remove_backend': True})
            self.assertTrue((await client.op({'op': 'handoff'}))['result']['applied'])
            self.assertEqual([c['method'] for c in await self.calls(client)], ['thread/resume'])

    async def test_managed_factory_refuses_missing_old_credentials_before_sdk_spawn(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d); pid = root / 'sdk.pid'
            with self.assertRaises(RuntimeError):
                await self.start(root, self.row(), managed=True,
                    scope={'binding': 'a' * 64, 'credential_id': 'b' * 32},
                    environment={'HOME': str(root), 'PATH': '/nonexistent', 'AGENTSDOCK_CODEX_RPC_FIXTURE': '1',
                                 'AGENTSDOCK_CODEX_RPC_PID_FILE': str(pid)})
            self.assertFalse(pid.exists())

    async def test_cross_kind_provider_id_change_stays_pending_before_native_effects(self):
        with tempfile.TemporaryDirectory() as d:
            client = await self.prepare(Path(d))
            row = await self.row_after(client)
            row['_codex_provider_pending'] = {'codex_provider': 'custom', 'codex_provider_binding': 'a' * 64, 'codex_provider_revision': 'b' * 32}
            await client.op({'op': 'seed', 'row': row})
            result = (await client.op({'op': 'handoff'}))['result']
            self.assertEqual(result['reason'], 'native_provider_change_unsupported')
            self.assertEqual(await self.row_after(client), row)
            self.assertEqual([c['method'] for c in await self.calls(client)], ['thread/resume'])
