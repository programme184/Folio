"""Native cross-chat ownership and rollback on synthetic, isolated databases.

The surrounding Python server still owns provider/API/route admission. These
checks establish SQLite migration boundaries, not live-provider acceptance.
"""
import asyncio
import inspect
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import agent_server

NATIVE = os.environ.get('AGENTSDOCK_RUST_CROSS_CHAT') == '1'
PAIR = 'pair_' + '1' * 32
ROUTE = 'route_' + '1' * 32


@unittest.skipUnless(NATIVE, 'native cross-chat opt-in not enabled')
class NativeCrossChatTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='native-cross-chat-')
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.store = agent_server.CrossChatStore(self.root / 'ledger.sqlite3')
        await self.store.initialize()

    async def instruction(self, store=None, **changes):
        arguments = dict(envelope_id='message-one', source_session_id='sender',
                         source_run_id='sender-run', target_session_id='recipient',
                         body='Exact 😀 message.', idempotency_key='message-key',
                         source_user_instruction='Explicit synthetic user task.',
                         source_user_delegation_action='route', authorization_kind='configured_route',
                         authorization_route_id=ROUTE, authorization_pair_id=PAIR, initial_status='stored')
        arguments.update(changes)
        return await (store or self.store).create_instruction(**arguments)

    async def test_every_public_operation_is_native_and_never_uses_python_sqlite(self):
        from _agentsdock_journal_scan import NativeCrossChatStore
        for name, method in vars(agent_server.CrossChatStore).items():
            if not name.startswith('_') and inspect.iscoroutinefunction(method):
                self.assertTrue(NativeCrossChatStore.supports(name), name)
                self.assertTrue(hasattr(method, '__wrapped__'), name)
        with patch.object(self.store, '_connect', side_effect=AssertionError('Python SQLite must not execute')):
            record, created = await self.instruction()
            self.assertTrue(created)
            self.assertIsInstance(await self.instruction(), tuple)
            listed = await self.store.mailbox_call('list_messages', 'recipient', None, [PAIR])
            self.assertEqual(listed['messages'][0]['body'], record['body'])
            read = await self.store.mailbox_call('read_sender', target_session_id='recipient', source_session_id='sender',
                                               reader_run_id='reader', request_id='read-one',
                                               allowed_pair_ids=[PAIR], now='2099-01-01T00:00:00Z')
            self.assertEqual(read['messages'][0]['message_id'], record['id'])
            self.assertEqual(await self.store.pending_terminal_lifecycle(), [])
            self.assertEqual(len(await self.store.for_source_run('sender-run')), 1)

    async def test_native_scalar_guards_reject_invalid_cas_and_provenance(self):
        native = self.store._native_cross_chat
        cases = [('update', {'envelope_id': 'never-created', 'expected': {'ready': True}, 'changes': {}}),
                 ('create_final_obligation', {'envelope_id': 'never-created', 'source_session_id': 'sender',
                   'source_run_id': 'run', 'target_session_id': 'recipient', 'idempotency_key': 'invalid-source',
                   'source_user_instruction': True})]
        for operation, arguments in cases:
            response = json.loads(native.call_json(operation, json.dumps(arguments),
                                                  '2099-01-01T00:00:00Z', 0.0, 'fixture-instance'))
            self.assertEqual(response['error']['kind'], 'invalid')
        self.assertIsNone(await self.store.get('never-created'))

    async def test_native_store_rejects_legacy_connection_reentry(self):
        with self.assertRaisesRegex(RuntimeError, 'Python SQLite connections are disabled'):
            self.store._connect()

    async def test_two_independent_stores_have_one_idempotent_winner(self):
        other = agent_server.CrossChatStore(self.store.path)
        await other.initialize()
        first, second = await asyncio.gather(self.instruction(), self.instruction(other, envelope_id='message-two'))
        self.assertEqual(sorted((first[1], second[1])), [False, True])
        self.assertEqual(first[0]['id'], second[0]['id'])
        with self.assertRaises(agent_server.HTTPException) as rejected:
            await self.instruction(other, body='Different body')
        self.assertEqual(rejected.exception.status_code, 409)
        self.assertEqual(len((await self.store.mailbox_call('list_messages', 'recipient', None, [PAIR]))['messages']), 1)

    async def test_expiry_is_committed_before_public_410(self):
        with patch.object(agent_server, 'now_iso', return_value='2099-01-01T00:00:00Z'):
            await self.store.create_exchange_obligation(exchange_id='expired-exchange', requester_session_id='sender',
                                                       authorization_source_run_id='sender-run', responder_session_id='recipient',
                                                       max_legs=6, expires_at='2098-01-01T00:00:00Z')
            with self.assertRaises(agent_server.HTTPException) as rejected:
                await self.store.create_initial_exchange_leg(exchange_id='expired-exchange', source_session_id='sender',
                                                             source_run_id='sender-run', target_session_id='recipient',
                                                             body='Expired request', idempotency_key='expired-key')
        self.assertEqual(rejected.exception.status_code, 410)
        durable = await self.store.get_exchange('expired-exchange')
        self.assertEqual(durable['status'], 'expired')
        self.assertEqual(durable['used_legs'], 0)
        self.assertEqual(await self.store.exchange_legs('expired-exchange'), [])

    async def test_native_schema_and_receipts_reopen_without_translation_in_legacy(self):
        from contextlib import closing
        legacy = agent_server.CrossChatStore(self.root / 'legacy.sqlite3')
        await agent_server.CrossChatStore.initialize.__wrapped__(legacy)
        def schema(path):
            with closing(sqlite3.connect(path)) as connection:
                return [(kind, name, ' '.join(sql.split())) for kind, name, sql in connection.execute(
                    "SELECT type,name,sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY type,name")]
        self.assertEqual(schema(self.store.path), schema(legacy.path))
        await self.instruction()
        receipt = await self.store.mailbox_call('read_sender', target_session_id='recipient', source_session_id='sender',
                                              reader_run_id='native-reader', request_id='durable-read',
                                              allowed_pair_ids=[PAIR], now='2099-01-01T00:00:00Z')
        import chat_mailbox
        with closing(sqlite3.connect(self.store.path)) as connection, connection:
            connection.row_factory = sqlite3.Row
            connection.execute('BEGIN IMMEDIATE')
            replay = chat_mailbox.read_sender(connection, target_session_id='recipient', source_session_id='sender',
                                             reader_run_id='legacy-reader', request_id='durable-read',
                                             allowed_pair_ids=[PAIR], now='2099-01-01T00:00:00Z')
        self.assertEqual(receipt['read_id'], replay['read_id'])
        self.assertEqual(receipt['messages'], replay['messages'])
        self.assertTrue(replay['replayed'])

    async def test_failed_mailbox_registration_rolls_back_envelope(self):
        with self.assertRaises(agent_server.chat_mailbox.MailboxConflict):
            await self.instruction(body='X' * 120_000)
        self.assertIsNone(await self.store.get('message-one'))
        self.assertEqual(await self.store.mailbox_call('unread_targets'), [])

    async def test_caller_cancellation_joins_native_mailbox_commit(self):
        await self.instruction()
        # Independent SQLite libraries in one process must not mix locking
        # state. Exercise the real OS writer fence from another process.
        blocker = subprocess.Popen([sys.executable, '-c',
            "import sqlite3,sys; db=sqlite3.connect(sys.argv[1]); db.execute('BEGIN IMMEDIATE'); "
            "print('locked',flush=True); sys.stdin.read(1); db.commit(); db.close()", str(self.store.path)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(blocker.stdout.readline().strip(), 'locked')
        task = asyncio.create_task(self.store.mailbox_call(
            'read_sender', target_session_id='recipient', source_session_id='sender',
            reader_run_id='cancelled-reader', request_id='cancelled-read',
            allowed_pair_ids=[PAIR], now='2099-01-01T00:00:00Z'))
        try:
            await asyncio.sleep(0.05)
            task.cancel()
            await asyncio.sleep(0.01)
            self.assertFalse(task.done())
        finally:
            blocker.stdin.write('x')
            blocker.stdin.flush()
            blocker.communicate(timeout=5)
        with self.assertRaises(asyncio.CancelledError):
            await task
        self.assertEqual(await self.store.mailbox_call('unread_targets'), [])
        replay = await self.store.mailbox_call('read_sender', target_session_id='recipient', source_session_id='sender',
                                              reader_run_id='retry-reader', request_id='cancelled-read',
                                              allowed_pair_ids=[PAIR], now='2099-01-01T00:00:00Z')
        self.assertTrue(replay['replayed'])
        self.assertEqual(len(replay['messages']), 1)
