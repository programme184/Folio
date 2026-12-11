"""Creation contract comparison with provider observations as explicit ports.

Real app acceptance is separate; no live provider parity is asserted here.
"""
import asyncio
import copy
import os
import random
import tempfile
import unittest
from unittest.mock import AsyncMock, Mock, patch

import agent_server as server


@unittest.skipUnless(os.environ.get('AGENTSDOCK_RUST_SESSIONS') == '1', 'native sessions disabled')
class RustSessionCreationTests(unittest.IsolatedAsyncioTestCase):
    async def compare(self, request, *, peers=None, runtime=None, title=None, options=None,
                      failure=None, event_failure=None):
        observations = []
        stores = []
        for index in range(2):
            store = server.SessionStore()
            stores.append(store)
            store.sessions = copy.deepcopy(peers or {})
            store.save = AsyncMock(side_effect=[failure, None] if failure else None)
            event = AsyncMock(side_effect=event_failure)
            preview = Mock(return_value=runtime or {
                'model': 'fixture-model', 'effort': 'high', 'codex_provider': 'default',
                'provider_connection': 'default', 'backend': request.get('backend') or 'codex'})
            provider_store = Mock()
            provider_store.control.return_value = {}
            provider_store.catalog.return_value = {}
            provider_store.for_session.return_value = 'fixture-owner'
            native_title = Mock(return_value=title)
            uuid = Mock(hex='0123456789abcdef1234567890abcdef')
            owned_files, roots, forget = Mock(), Mock(), AsyncMock()
            dirty = set()
            with patch.multiple(server, now_iso=lambda: '2026-12-12T00:00:00Z',
                                ensure_dirs=Mock(), append_event=event,
                                preview_session_runtime_update=preview,
                                CODEX_PROVIDER_STORE=provider_store,
                                read_native_session_title=native_title,
                                ensure_codex_thread_not_pending_fork_cleanup=Mock(),
                                delete_session_owned_file_records=owned_files,
                                delete_session_local_roots=roots, forget_event_seq=forget,
                                HISTORY_SEARCH_DIRTY=dirty), patch.object(server.uuid, 'uuid4', return_value=uuid):
                method = server.SessionStore.create.__wrapped__ if index == 0 else server.SessionStore.create
                try:
                    row = await method(store, server.CreateSessionRequest(**request), **(options or {}))
                    self.assertIs(store.sessions[row['id']], row)
                    outcome = ('ok', copy.deepcopy(row))
                except (server.HTTPException, OSError, asyncio.CancelledError) as exc:
                    outcome = ('error', type(exc), getattr(exc, 'status_code', None), str(exc))
            observations.append((outcome, copy.deepcopy(store.sessions), preview.call_args_list,
                                 native_title.call_args_list, store.save.call_args_list,
                                 event.call_args_list, owned_files.call_args_list,
                                 roots.call_args_list, forget.call_args_list, dirty))
        self.assertEqual(observations[0], observations[1], request)
        return stores[1], observations[1]

    async def test_generated_creation_defaults_titles_permissions_and_sections_match(self):
        generator = random.Random(139)
        with tempfile.TemporaryDirectory() as directory:
            for _ in range(90):
                request = {
                    'backend': generator.choice(['codex', 'claude', 'cursor', 'opencode', 'gemini']),
                    'cwd': directory, 'title': generator.choice([None, '', 'New chat', '标题 😀']),
                    'folder': generator.choice([None, '', 'General', '  文档  ']),
                    'pinned': generator.choice([None, True, False]),
                    'archived': generator.choice([None, True, False]),
                    'auto_title_enabled': generator.choice([None, True, False]),
                    'provider_jobs_access': generator.choice([None, 'blocked', 'read_only', 'full']),
                    'system_prompt': generator.choice([None, '', ' 上下文\n', '\u001c😀\u001f']),
                    'codex_permission_profile': generator.choice([None, '', ' safe-profile ', '  ']),
                }
                peers = {'peer': {'id': 'peer', 'folder': request['folder'] or 'General',
                                  'sort_order': -1000, 'pinned': request['pinned'], 'archived': request['archived']}}
                with self.subTest(request=request):
                    await self.compare(request, peers=peers)

    async def test_resume_and_import_title_provenance_match(self):
        for backend in ('codex', 'claude', 'cursor', 'opencode'):
            for title in (None, 'New chat', f'Resumed {backend.title()} abcdefgh', 'Manual'):
                request = {'backend': backend, 'cwd': tempfile.gettempdir(),
                           'provider_session_id': 'abcdefgh-thread', 'title': title}
                for provider_title in (None, 'Native title'):
                    await self.compare(request, title=provider_title)
                await self.compare(request, title='Unused', options={'initializing_import': True})

    async def test_parked_identities_are_trimmed_and_validate_inactive_backends(self):
        for backend in ('codex', 'claude', 'cursor', 'opencode'):
            await self.compare({'backend': backend, 'cwd': tempfile.gettempdir(),
                                'codex_thread_id': 'parked-codex', 'claude_session_id': 'parked-claude',
                                'cursor_session_id': ' cursor.123 ', 'opencode_session_id': '\u001copen:123\u001f'})
            for field in ('cursor_session_id', 'opencode_session_id'):
                for invalid in ('../escape', '汉字', 'a' * 257, ' ', 'a/b'):
                    await self.compare({'backend': backend, field: invalid})

    async def test_fork_runtime_inheritance_and_import_staging_match(self):
        peers = {'parent': {'id': 'parent', 'codex_provider': 'custom', 'codex_provider_revision': 'parent-r1',
                            'codex_provider_binding': {'model': 'parent-model'},
                            'provider_connection': 'custom', 'provider_connection_revision': 'connection-r1'}}
        for request in ({'codex_provider': 'custom'}, {'provider_connection': 'custom'}, {}):
            for fork, importing in ((True, False), (False, True), (True, True)):
                await self.compare(request, peers=peers, options={
                    'parent_id': 'parent', 'initializing_fork': fork, 'initializing_import': importing,
                    'runtime_defaults': {'codex_provider': 'default', 'provider_connection': 'default'}})

    async def test_create_failure_and_cancellation_join_existing_cleanup(self):
        for failure in (OSError('fixture write failed'), asyncio.CancelledError()):
            store, outcome = await self.compare({'title': 'Rollback'}, failure=failure)
            self.assertFalse(store.sessions)
            self.assertEqual(len(outcome[6]), 1)
            self.assertEqual(len(outcome[7]), 1)
            self.assertEqual(len(outcome[8]), 1)
        for failure in (OSError('fixture event failed'), asyncio.CancelledError()):
            store, outcome = await self.compare({'title': 'Rollback event'}, event_failure=failure)
            self.assertFalse(store.sessions)
            self.assertEqual(len(outcome[4]), 2)
            self.assertEqual(len(outcome[6]), 1)

    async def test_backend_ask_and_custom_resume_errors_match(self):
        for request in ({'backend': 'unknown'}, {'backend': ' CLAUDE'},
                        {'backend': 'claude', 'ask_only': True},
                        {'backend': 'cursor', 'provider_connection': 'custom', 'session_id': 'native'},
                        {'provider_connection': 'custom', 'claude_session_id': 'parked'}):
            await self.compare(request)

    async def test_agent_creation_private_objects_never_enter_json_bridge(self):
        private = object()
        store = server.SessionStore()
        store.save = AsyncMock()
        with patch.multiple(server, ensure_dirs=Mock(), append_event=AsyncMock()):
            row = await store.create(server.CreateSessionRequest(title='New chat'),
                                     agent_creation={'private': private})
        self.assertIs(row['_agent_chat_creation']['private'], private)
        self.assertNotIn('_empty_chat_cleanup', row)
