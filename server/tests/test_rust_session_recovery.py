"""Differential startup decisions, cleanup effects and runtime reset.

No live provider retirement or native public-API parity is asserted here.
"""
import asyncio
import copy
import json
import os
from pathlib import Path
import random
import tempfile
import unittest
from unittest.mock import AsyncMock, Mock, patch

import agent_server as server


@unittest.skipUnless(os.environ.get('AGENTSDOCK_RUST_SESSIONS') == '1', 'native sessions disabled')
class RustSessionRecoveryTests(unittest.IsolatedAsyncioTestCase):
    async def compare(self, records, *, pending=(), failed_cleanup_write=False,
                      reconcile=False, missing=False, save_failure=None):
        outcomes = []
        for index in range(2):
            with tempfile.TemporaryDirectory(prefix='native-recovery-contract-') as directory:
                root = Path(directory)
                path = root / 'sessions.json'
                if not missing:
                    path.write_text(json.dumps(records))
                store = server.SessionStore()
                if missing:
                    store.sessions = copy.deepcopy(records)
                store.save = AsyncMock(side_effect=save_failure)
                cleanup = Mock(side_effect=OSError('fixture denied ledger') if failed_cleanup_write else None)
                files, roots, forget = Mock(), Mock(), AsyncMock()
                thread_index, subagent_index, subagent_state = {}, {'old': 1}, {'old': 1}
                deleting, tombstones, abandoned, dirty = {'old'}, {'old'}, {'old'}, set()
                team = Mock(return_value=reconcile)
                cross = Mock(return_value=reconcile)
                with patch.multiple(server, SESSIONS_FILE=path, ensure_dirs=Mock(), now_iso=lambda:'fixed-now',
                        read_abandoned_fork_thread_ids=lambda:set(pending),
                        write_abandoned_fork_thread_ids=cleanup,
                        ABANDONED_FORK_PROVIDER_THREADS=abandoned, HISTORY_SEARCH_DIRTY=dirty,
                        DELETING_SESSIONS=deleting, DELETED_SESSION_TOMBSTONES=tombstones,
                        CODEX_THREAD_SESSION_INDEX=thread_index, CODEX_SUBAGENT_SESSION_INDEX=subagent_index,
                        CODEX_SUBAGENT_STATE=subagent_state, rebuild_codex_subagent_indexes=Mock(),
                        delete_session_owned_file_records=files, delete_session_local_roots=roots,
                        forget_event_seq=forget,
                        reconcile_pending_provider_team_mail_grant=team,
                        reconcile_pending_provider_cross_chat_grant=cross,
                        reconcile_session_emergency_alerts=Mock(return_value=False),
                        reconcile_session_agent_notifications=Mock(return_value=False)):
                    method = server.SessionStore.load.__wrapped__ if index == 0 else server.SessionStore.load
                    try:
                        await method(store)
                        outcome = ('ok', copy.deepcopy(store.sessions))
                    except (RuntimeError, AttributeError, TypeError, OSError, asyncio.CancelledError) as exc:
                        outcome = ('error', type(exc), str(exc))
                outcomes.append((outcome, store.save.call_args_list, cleanup.call_args_list,
                    files.call_args_list, roots.call_args_list, forget.call_args_list,
                    thread_index, subagent_index, subagent_state, deleting, tombstones,
                    abandoned, dirty, team.call_args_list, cross.call_args_list))
        self.assertEqual(outcomes[0], outcomes[1])
        return outcomes[1]

    async def test_runtime_permission_identity_effort_and_process_owned_resets_match(self):
        generator = random.Random(54)
        records = {}
        for index in range(120):
            row = {'id': str(index), 'backend': generator.choice(['codex', 'claude', 'cursor', 'gemini', 'opencode', ' CODEX ']),
                   'effort': generator.choice([None, '', 'high', 'extra high', ' EXTRA-HIGH ', 'ultra', 'bad', False, 0, ['A', True]]),
                   'provider_jobs_access': generator.choice([None, '', 'FULL', 'read_only', ' blocked ', 'bad', ['blocked']]),
                   'claude_permission_mode': generator.choice([None, 'auto', 'plan', ' DEFAULT ', 'invalid']),
                   'cursor_permission_mode': generator.choice([None, 'plan', ' full_access ', 'invalid']),
                   'opencode_permission_mode': generator.choice([None, 'default', 'plan', 'invalid']),
                   'claude_pending_interaction_count': generator.choice([0, False, 1, 4]),
                   'claude_needs_user_action': generator.choice([False, 0, True]),
                   'codex_pending_interaction_count': generator.choice([0, False, 2]),
                   'codex_needs_user_action': generator.choice([False, 0, True]),
                   'codex_thread_status': {'type': 'active'}, '_codex_token_usage_terminal': 'stale',
                   'session_id': generator.choice([None, '', ' thread-123 ', '../escape', 'a'*257]),
                   'cursor_instruction_hash': 'old', 'cursor_instruction_version': 3,
                   'codex_goal': {'status': generator.choice(['active', 'paused', 'complete']), 'objective': 'retain objective', 'unknown': {'future': True}},
                   'sort_order': index*1000, '_private_future': {'retain': ['one']}}
            records[str(index)] = row
        await self.compare(records)

    async def test_staged_imports_never_retire_the_source_and_forks_need_durable_reference(self):
        records = {
            'normal': {'id': 'normal', 'backend': 'codex'},
            'import': {'id': 'import', '_fork_initializing': True, '_history_import_initializing': True,
                       'backend': 'codex', 'session_id': 'source-never-retire'},
            'fork': {'id': 'fork', '_fork_initializing': True, 'backend': 'codex', 'codex_thread_id': 'new-provider-fork'},
            'empty-fork': {'id': 'empty-fork', '_fork_initializing': True, 'backend': 'codex'},
            'parked-fork': {'id': 'parked-fork', '_fork_initializing': True, 'backend': 'claude', 'session_id': 'parked'},
        }
        for failed in (False, True):
            for pending in ((), ('new-provider-fork',), ('parked',)):
                with self.subTest(failed=failed, pending=pending):
                    await self.compare(records, pending=pending, failed_cleanup_write=failed)

    async def test_grant_reconciliation_keeps_durable_save_and_pending_route_projection(self):
        await self.compare({'a': {'id': 'a', 'backend': 'codex', 'sort_order': 1000}}, reconcile=True)

    async def test_missing_file_does_not_discard_existing_host_records(self):
        await self.compare({'a': {'id': 'a', 'backend': 'claude', 'sort_order': 1000}}, missing=True)

    async def test_failed_or_cancelled_startup_save_is_never_acknowledged(self):
        for failure in (OSError('fixture failed save'), asyncio.CancelledError()):
            outcome = await self.compare({'a': {'id': 'a', 'backend': 'codex', 'sort_order': 1000}}, save_failure=failure)
            self.assertEqual(outcome[0][0], 'error')

    async def test_invalid_root_and_rows_do_not_become_empty_snapshots(self):
        for value in ([], ['invalid'], {'a': None}, {'a': 7}):
            with self.subTest(value=value):
                await self.compare(value)

    async def test_opaque_goal_and_private_data_stay_outside_json_adapter(self):
        private = object()
        goal = {'status': 'active', 'objective': private}
        row = {'id': 'a', 'backend': 'codex', 'codex_goal': goal, '_opaque': private, 'sort_order': 1000}
        store = server.SessionStore()
        store.sessions = {'a': row}
        store.save = AsyncMock()
        with tempfile.TemporaryDirectory() as directory, patch.multiple(server,
                SESSIONS_FILE=Path(directory)/'missing.json', ensure_dirs=Mock(),
                read_abandoned_fork_thread_ids=lambda:set(), rebuild_codex_subagent_indexes=Mock()):
            await store.load()
        self.assertIs(store.sessions['a'], row)
        self.assertIs(row['_opaque'], private)
        self.assertIs(row['codex_goal']['objective'], private)
        self.assertEqual(goal['status'], 'active')
        self.assertEqual(row['codex_goal']['status'], 'paused')
