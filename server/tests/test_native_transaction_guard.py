"""Maintained legacy host refuses unresolved native decisions without a wheel.
Signed old-version installer/rollback bridging requires separate acceptance.
"""
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import agent_server as server
from native_transaction_guard import require_recovered_sessions


class NativeTransactionGuardTests(unittest.IsolatedAsyncioTestCase):
    async def test_startup_and_both_writers_preserve_unrecovered_snapshot(self):
        with tempfile.TemporaryDirectory(prefix='native-transaction-guard-') as directory:
            root=Path(directory);(root/'admin').mkdir(mode=0o700)
            path=root/'sessions.json';original=b'{"fixture":{"id":"fixture","provider_jobs_access":"full"}}'
            path.write_bytes(original);marker=root/'admin/session-transaction.json';marker.write_text('unresolved native intent')
            store=server.SessionStore();sentinel=object();store.sessions={'untouched':sentinel}
            with patch.object(server,'SESSIONS_FILE',path), patch.object(server,'ensure_dirs') as directories:
                with self.assertRaisesRegex(RuntimeError,'Native session transaction recovery'):
                    await store.load()
                directories.assert_not_called()
            self.assertIs(store.sessions['untouched'],sentinel)
            for enabled in ('0','1'):
                with patch.dict(os.environ,{'AGENTSDOCK_RUST_STORAGE':enabled}):
                    with self.assertRaisesRegex(RuntimeError,'Native session transaction recovery'):
                        server._write_sessions_json_text_locked(path,'{}',durable=True)
                self.assertEqual(path.read_bytes(),original)
            marker.unlink();require_recovered_sessions(path)

    async def test_dangling_marker_and_inspection_errors_fail_closed(self):
        with tempfile.TemporaryDirectory(prefix='native-transaction-guard-') as directory:
            root=Path(directory);(root/'admin').mkdir(mode=0o700);path=root/'sessions.json'
            marker=root/'admin/session-transaction.json';marker.symlink_to(root/'missing')
            with self.assertRaises(RuntimeError):require_recovered_sessions(path)
            marker.unlink()
            with patch('native_transaction_guard.os.lstat',side_effect=PermissionError('fixture denial')):
                with self.assertRaisesRegex(RuntimeError,'Cannot verify'):require_recovered_sessions(path)
