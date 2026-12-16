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
    async def test_session_event_intent_blocks_legacy_load_and_writes(self):
        with tempfile.TemporaryDirectory(prefix='native-session-event-guard-') as directory:
            root=Path(directory);(root/'admin').mkdir(mode=0o700)
            path=root/'sessions.json';path.write_bytes(b'{}')
            marker=root/'admin/session-event-transaction.json';marker.write_bytes(b'private event intent')
            store=server.SessionStore()
            with patch.object(server,'SESSIONS_FILE',path),patch.object(server,'ensure_dirs') as directories:
                with self.assertRaisesRegex(RuntimeError,'Native session event transaction recovery'):await store.load()
                directories.assert_not_called()
                for enabled in ('0','1'):
                    with patch.dict(os.environ,{'AGENTSDOCK_RUST_STORAGE':enabled}):
                        with self.assertRaisesRegex(RuntimeError,'Native session event transaction recovery'):
                            server._write_sessions_json_text_locked(path,'{"changed":{}}',durable=True)
            self.assertEqual(path.read_bytes(),b'{}')
            self.assertEqual(marker.read_bytes(),b'private event intent')

    async def test_handoff_intent_blocks_legacy_load_and_writes_in_both_modes(self):
        with tempfile.TemporaryDirectory(prefix='native-handoff-guard-') as directory:
            root=Path(directory);(root/'admin').mkdir(mode=0o700)
            path=root/'sessions.json';path.write_bytes(b'{}')
            marker=root/'admin/provider-handoff-transaction.json';marker.write_bytes(b'private handoff intent')
            store=server.SessionStore()
            with patch.object(server,'SESSIONS_FILE',path),patch.object(server,'ensure_dirs') as directories:
                with self.assertRaisesRegex(RuntimeError,'Native provider handoff recovery'):await store.load()
                directories.assert_not_called()
                for enabled in (False,True):
                    with patch.dict(os.environ,{'AGENTSDOCK_RUST_STORAGE':'1' if enabled else '0'}):
                        with self.assertRaisesRegex(RuntimeError,'handoff'):
                            server._write_sessions_json_text_locked(path,'{"changed":{}}',durable=True)
            self.assertEqual(path.read_bytes(),b'{}')
            self.assertEqual(marker.read_bytes(),b'private handoff intent')
    async def test_application_settings_intent_blocks_legacy_load_and_writes_in_both_modes(self):
        with tempfile.TemporaryDirectory(prefix='native-application-guard-') as directory:
            root=Path(directory);(root/'admin').mkdir(mode=0o700)
            path=root/'sessions.json';path.write_bytes(b'{}')
            marker=root/'admin/provider-change-transaction.json';marker.write_bytes(b'private application intent')
            store=server.SessionStore()
            with patch.object(server,'SESSIONS_FILE',path),patch.object(server,'ensure_dirs') as directories:
                with self.assertRaisesRegex(RuntimeError,'Native provider application change recovery'):await store.load()
                directories.assert_not_called()
            for enabled in ('0','1'):
                with patch.dict(os.environ,{'AGENTSDOCK_RUST_STORAGE':enabled}):
                    with self.assertRaisesRegex(RuntimeError,'Native provider application change recovery'):
                        server._write_sessions_json_text_locked(path,'{"changed":{}}',durable=True)
            self.assertEqual(path.read_bytes(),b'{}')
            self.assertEqual(marker.read_bytes(),b'private application intent')
    async def test_pending_owned_cleanup_blocks_startup_and_writes_without_a_native_module(self):
        with tempfile.TemporaryDirectory(prefix='native-cleanup-guard-') as directory:
            root=Path(directory);(root/'admin').mkdir(mode=0o700);path=root/'sessions.json';path.write_bytes(b'{}')
            marker=root/'admin/session-cleanups.json';marker.write_text('opaque pending cleanup')
            store=server.SessionStore()
            with patch.object(server,'SESSIONS_FILE',path),patch.object(server,'ensure_dirs') as directories:
                with self.assertRaisesRegex(RuntimeError,'Native session cleanup recovery'):await store.load()
                directories.assert_not_called()
            for enabled in ('0','1'):
                with patch.dict(os.environ,{'AGENTSDOCK_RUST_STORAGE':enabled}):
                    with self.assertRaisesRegex(RuntimeError,'Native session cleanup recovery'):
                        server._write_sessions_json_text_locked(path,'{"new":{}}',durable=True)
            self.assertEqual(path.read_bytes(),b'{}');self.assertEqual(marker.read_text(),'opaque pending cleanup')

    async def test_unrecovered_provider_binding_prevents_legacy_startup_and_snapshot_writes(self):
        with tempfile.TemporaryDirectory(prefix='native-provider-guard-') as directory:
            root=Path(directory);(root/'admin').mkdir(mode=0o700);path=root/'sessions.json'
            path.write_bytes(b'{}');marker=root/'admin/provider-fork-transaction.json';marker.write_bytes(b'pending original scope')
            store=server.SessionStore()
            with patch.object(server,'SESSIONS_FILE',path),patch.object(server,'ensure_dirs') as directories:
                with self.assertRaisesRegex(RuntimeError,'Native provider fork transaction recovery'):await store.load()
                directories.assert_not_called()
            for enabled in ('0','1'):
                with patch.dict(os.environ,{'AGENTSDOCK_RUST_STORAGE':enabled}):
                    with self.assertRaisesRegex(RuntimeError,'Native provider fork transaction recovery'):
                        server._write_sessions_json_text_locked(path,'{"new":{}}',durable=True)
            self.assertEqual(path.read_bytes(),b'{}');self.assertEqual(marker.read_bytes(),b'pending original scope')

    async def test_unrecovered_settings_never_allow_legacy_startup_or_snapshot_writes(self):
        with tempfile.TemporaryDirectory(prefix='native-settings-guard-') as directory:
            root=Path(directory);(root/'admin').mkdir(mode=0o700);path=root/'sessions.json';path.write_bytes(b'{}')
            marker=root/'admin/provider-settings-transaction.json';marker.write_bytes(b'private undecided settings')
            store=server.SessionStore()
            with patch.object(server,'SESSIONS_FILE',path),patch.object(server,'ensure_dirs') as directories:
                with self.assertRaisesRegex(RuntimeError,'Native provider settings transaction recovery'):await store.load()
                directories.assert_not_called()
            for enabled in ('0','1'):
                with patch.dict(os.environ,{'AGENTSDOCK_RUST_STORAGE':enabled}):
                    with self.assertRaisesRegex(RuntimeError,'Native provider settings transaction recovery'):
                        server._write_sessions_json_text_locked(path,'{"changed":{}}',durable=True)
            self.assertEqual(path.read_bytes(),b'{}');self.assertEqual(marker.read_bytes(),b'private undecided settings')

    async def test_startup_synchronizes_ambiguous_absence_and_rejects_sync_failure(self):
        if os.name!='posix':self.skipTest('directory fsync requires POSIX')
        with tempfile.TemporaryDirectory(prefix='native-cleanup-absence-') as directory:
            root=Path(directory);(root/'admin').mkdir(mode=0o700);path=root/'sessions.json'
            with patch('native_transaction_guard.os.fsync') as sync:
                require_recovered_sessions(path);sync.assert_not_called()
                require_recovered_sessions(path,sync_absence=True);sync.assert_called_once()
            with patch('native_transaction_guard.os.fsync',side_effect=OSError('fixture fsync failure')):
                with self.assertRaisesRegex(RuntimeError,'Cannot synchronize'):require_recovered_sessions(path,sync_absence=True)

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
