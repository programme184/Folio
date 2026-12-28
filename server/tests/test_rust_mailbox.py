"""Run the maintained mailbox contract against native Rust SQLite ownership.

This driver is test-only, not a provider/API compatibility bridge. Python never
executes mailbox SQL or mutations on behalf of Rust. Fixture SQL and Rust
operations share one connection/transaction in the independent native process.
"""
import inspect
import json
import os
from pathlib import Path
import subprocess
import threading
import unittest
from unittest.mock import patch

import chat_mailbox
from server.tests import test_chat_mailbox as contract

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_MAILBOX_DRIVER')
FUNCTIONS = ('initialize', 'store_message', 'list_senders', 'list_messages', 'read_sender',
             'exclude_message', 'cancel_message', 'exclude_pair', 'exclude_session',
             'pending_read_events', 'unread_targets', 'mark_read_event_published',
             'claim_wake', 'admit_wake', 'release_wake', 'suppress_wake', 'recover_wakes')


class NativeRow:
    def __init__(self, columns, values):
        self.columns, self.values = columns, values

    def keys(self):
        return self.columns

    def __getitem__(self, key):
        return self.values[key if isinstance(key, int) else self.columns.index(key)]

    def __iter__(self):
        return iter(self.values)


class NativeCursor:
    def __init__(self, result):
        self.rows = [NativeRow(result['columns'], values) for values in result['rows']]
        self.rowcount = result['rowcount']

    def fetchone(self):
        return self.rows.pop(0) if self.rows else None

    def fetchall(self):
        rows, self.rows = self.rows, []
        return rows

    def __iter__(self):
        return iter(self.fetchall())


class NativeConnection:
    def __init__(self, path):
        self.process = subprocess.Popen([DRIVER, str(path)], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.PIPE, encoding="utf-8")
        self.row_factory = None

    def call(self, operation, arguments):
        self.process.stdin.write(json.dumps({'op': operation, 'args': arguments}, ensure_ascii=False) + '\n')
        self.process.stdin.flush()
        line = self.process.stdout.readline()
        if not line:
            raise RuntimeError('Native mailbox process exited: ' + self.process.stderr.read())
        response = json.loads(line)
        if 'error' in response:
            error = response['error']
            error_type = {'conflict': chat_mailbox.MailboxConflict, 'invalid': ValueError,
                          'transaction': RuntimeError}.get(error['kind'], RuntimeError)
            raise error_type(error['message'])
        return response['ok']

    def execute(self, sql, params=()):
        return NativeCursor(self.call('sql', {'sql': sql, 'params': list(params)}))

    def commit(self):
        self.call('commit', {})

    def rollback(self):
        self.call('rollback', {})

    def __enter__(self):
        return self

    def __exit__(self, kind, value, traceback):
        self.rollback() if kind else self.commit()

    def close(self):
        if self.process.stdin.closed:
            return
        self.process.stdin.close()
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=5)
        self.process.stdout.close()
        self.process.stderr.close()


def native_function(name, original):
    signature = inspect.signature(original)

    def invoke(*args, **kwargs):
        bound = signature.bind(*args, **kwargs)
        bound.apply_defaults()
        arguments = dict(bound.arguments)
        connection = arguments.pop('connection')
        if 'allowed_pair_ids' in arguments:
            arguments['allowed_pair_ids'] = list(arguments['allowed_pair_ids'])
        return connection.call(name, arguments)
    return invoke


@unittest.skipUnless(DRIVER and Path(DRIVER).is_file(), 'native mailbox contract driver not built')
class RustMailboxContractTests(contract.ChatMailboxTests):
    def setUp(self):
        connect_patch = patch.object(contract.sqlite3, 'connect', NativeConnection)
        connect_patch.start()
        self.addCleanup(connect_patch.stop)
        for name in FUNCTIONS:
            function_patch = patch.object(chat_mailbox, name, native_function(name, getattr(chat_mailbox, name)))
            function_patch.start()
            self.addCleanup(function_patch.stop)
        super().setUp()


@unittest.skipUnless(DRIVER and Path(DRIVER).is_file(), 'native mailbox contract driver not built')
class RustMailboxProcessTests(unittest.TestCase):
    def setUp(self):
        self.fixture = contract.ChatMailboxTests()
        self.fixture.setUp()
        self.addCleanup(self.fixture.doCleanups)
        with self.fixture.transaction():
            self.fixture.store('racing-message')
        self.fixture.connection.close()
        self.connections = []
        self.addCleanup(lambda: [c.close() for c in reversed(self.connections)])

    def connect(self):
        connection = NativeConnection(self.fixture.path)
        self.connections.append(connection)
        return connection

    def read(self, connection):
        return native_function('read_sender', chat_mailbox.read_sender)(
            connection, target_session_id='recipient', source_session_id='sender',
            reader_run_id='native-reader', request_id='native-request',
            allowed_pair_ids=[contract.PAIR], now=contract.NOW)

    def test_read_and_cancel_in_separate_sqlite_processes_have_one_winner(self):
        first, second = self.connect(), self.connect()
        first.execute('BEGIN IMMEDIATE')
        page = self.read(first)
        entered, done = threading.Event(), threading.Event()
        outcome = []
        def cancel():
            entered.set()
            try:
                second.execute('BEGIN IMMEDIATE')
                native_function('cancel_message', chat_mailbox.cancel_message)(second, 'racing-message', now=contract.NOW)
                second.commit()
                outcome.append('cancelled')
            except Exception as error:
                second.rollback()
                outcome.append(error)
            finally:
                done.set()
        thread = threading.Thread(target=cancel)
        thread.start()
        try:
            self.assertTrue(entered.wait(3))
            self.assertFalse(done.wait(0.05), 'competing writer bypassed BEGIN IMMEDIATE')
        finally:
            first.commit()
            thread.join(timeout=10)
        self.assertFalse(thread.is_alive())
        self.assertIsInstance(outcome[0], chat_mailbox.MailboxConflict)
        self.assertEqual([m['message_id'] for m in page['messages']], ['racing-message'])
        state = second.execute("SELECT read_at,excluded_at FROM chat_mailbox_messages").fetchone()
        self.assertEqual(tuple(state), (contract.NOW, None))

    def test_killed_uncommitted_reader_leaves_message_and_receipts_recoverable(self):
        first = self.connect()
        first.execute('BEGIN IMMEDIATE')
        self.read(first)
        first.process.kill()
        first.process.wait(timeout=5)
        # Close pipes without asking the dead process to commit or roll back.
        first.close()
        recovered = self.connect()
        self.assertEqual(recovered.execute('SELECT COUNT(*) FROM chat_mailbox_reads').fetchone()[0], 0)
        self.assertEqual(recovered.execute('SELECT read_at FROM chat_mailbox_messages').fetchone()[0], None)
        with recovered:
            recovered.execute('BEGIN IMMEDIATE')
            self.assertEqual(len(self.read(recovered)['messages']), 1)

    def test_native_receipt_is_replayable_by_legacy_connection_after_reopen(self):
        connection = self.connect()
        with connection:
            connection.execute('BEGIN IMMEDIATE')
            original = self.read(connection)
        connection.close()
        # Reopen with the maintained SQLite implementation, without exporting,
        # rebuilding or translating the database between runtimes.
        legacy = contract.sqlite3.connect(self.fixture.path)
        legacy.row_factory = contract.sqlite3.Row
        self.addCleanup(legacy.close)
        legacy.execute('BEGIN IMMEDIATE')
        with legacy:
            repeated = chat_mailbox.read_sender(legacy, target_session_id='recipient', source_session_id='sender',
                              reader_run_id='legacy-reopened-reader', request_id='native-request',
                              allowed_pair_ids=[contract.PAIR], now=contract.NOW)
        self.assertEqual(original['read_id'], repeated['read_id'])
        self.assertEqual(original['messages'], repeated['messages'])
        self.assertTrue(repeated['replayed'])
        self.assertEqual(len(chat_mailbox.pending_read_events(legacy)), 1)

    def test_write_failure_rolls_back_receipt_and_preserves_unread_message(self):
        connection = self.connect()
        connection.execute("""CREATE TRIGGER fail_page BEFORE INSERT ON chat_mailbox_read_pages
                           BEGIN SELECT RAISE(FAIL,'injected page write failure'); END""")
        with self.assertRaisesRegex(RuntimeError, 'injected page write failure'), connection:
            connection.execute('BEGIN IMMEDIATE')
            self.read(connection)
        self.assertEqual(connection.execute('SELECT COUNT(*) FROM chat_mailbox_reads').fetchone()[0], 0)
        self.assertIsNone(connection.execute('SELECT read_at FROM chat_mailbox_messages').fetchone()[0])
        connection.execute('DROP TRIGGER fail_page')
        with connection:
            connection.execute('BEGIN IMMEDIATE')
            self.assertEqual(len(self.read(connection)['messages']), 1)


if __name__ == '__main__':
    unittest.main()
