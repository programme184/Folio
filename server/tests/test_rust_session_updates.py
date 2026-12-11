"""Differential settings transitions; runtime observations remain host ports.
No provider request, SDK content parity or standalone API cutover is asserted.
"""
import asyncio
import copy
import os
import random
import tempfile
import unittest
from unittest.mock import AsyncMock, patch

import agent_server as server


@unittest.skipUnless(os.environ.get('AGENTSDOCK_RUST_SESSIONS') == '1', 'native sessions disabled')
class RustSessionUpdateTests(unittest.IsolatedAsyncioTestCase):
    async def compare(self, session, changes, runtime=None, fail=False):
        stores = [server.SessionStore(), server.SessionStore()]
        for store in stores:
            store.sessions = {'subject': copy.deepcopy(session), 'peer': {'id': 'peer', 'folder': 'General', 'sort_order': -1000}}
            store.save = AsyncMock(side_effect=[OSError('synthetic failed write'), None, None] if fail else None)
        observations = []
        for index, store in enumerate(stores):
            kwargs = {'now_iso': lambda: '2026-12-12T00:00:00Z', 'append_event': AsyncMock(),
                      'cancel_generated_session_title': unittest.mock.Mock()}
            if runtime is not None:
                kwargs['preview_session_runtime_update'] = lambda *args: copy.deepcopy(runtime)
            with patch.multiple(server, **kwargs):
                method = server.SessionStore.update.__wrapped__ if index == 0 else server.SessionStore.update
                try:
                    value = await method(store, 'subject', copy.deepcopy(changes))
                except (server.HTTPException, OSError, asyncio.CancelledError) as error:
                    outcome = ('error', type(error), getattr(error, 'status_code', None), str(error))
                else:
                    self.assertIs(value, store.sessions['subject'])
                    outcome = ('ok', value)
                observations.append((outcome, copy.deepcopy(store.sessions), kwargs['append_event'].call_args_list,
                                     kwargs['cancel_generated_session_title'].call_args_list, store.save.call_args_list))
        self.assertEqual(observations[0], observations[1], changes)
        return stores[1]

    def record(self, backend='codex'):
        return {'id': 'subject', 'backend': backend, 'codex_provider': 'default', 'provider_connection': 'default',
                'folder': 'General', 'title': 'New chat', '_title_source': 'placeholder', '_title_auto_value': 'New chat',
                '_title_seed': 'seed', 'model': None, 'effort': None, 'sort_order': 1000,
                'pinned': False, 'archived': False, 'provider_jobs_access': 'blocked', 'cwd': tempfile.gettempdir(),
                'opencode_permission_mode': 'default', '_private_future': {'retain': [1, 2, 3]}}

    async def test_random_valid_public_settings_and_runtime_transitions_match(self):
        seed = random.Random(42)
        settings = [('title', ['New chat', 'Manual title', '标题 😀']), ('folder', ['General', 'Other', 'ß']),
                    ('ask_only', [True, False, None]), ('auto_title_enabled', [True, False, None]),
                    ('pinned', [True, False, None]), ('archived', [True, False, None]),
                    ('system_prompt', [' text\n ', None, '', '\u001c上下文\u001f']),
                    ('provider_jobs_access', ['full', 'read_only', 'blocked', None]),
                    ('claude_permission_mode', ['default', 'auto', 'plan', 'dontAsk']),
                    ('cursor_permission_mode', ['default', 'full_access', 'plan']),
                    ('opencode_permission_mode', ['default', 'full_access', 'plan']),
                    ('gemini_permission_mode', ['default', 'autoEdit', 'yolo', 'plan']),
                    ('codex_approval_policy', ['never', 'on-request', 'untrusted', None]),
                    ('codex_sandbox_mode', ['read-only', 'workspace-write', 'danger-full-access']),
                    ('codex_approvals_reviewer', ['user', 'auto_review', 'guardian_subagent']),
                    ('codex_permission_profile', [None, '', ' safe-profile ', '甲' * 240])]
        for _ in range(160):
            session = self.record(seed.choice(['codex', 'claude', 'cursor', 'opencode', 'gemini']))
            changes = {key: seed.choice(values) for key, values in seed.sample(settings, seed.randrange(1, 5))}
            session.update(pinned=seed.choice([True, False]), archived=seed.choice([True, False]))
            with self.subTest(backend=session['backend'], changes=changes):
                await self.compare(session, changes)
        for backend in ['codex', 'claude', 'cursor', 'opencode', 'gemini']:
            await self.compare(self.record(), {'backend': backend, 'title': 'Switch'})

    async def test_opencode_mode_change_rotates_bound_identity(self):
        record = self.record('opencode')
        record.update(session_id='opencode-thread', opencode_session_id='opencode-thread',
                      opencode_session_cwd='/fixture', opencode_instruction_hash='old-hash', opencode_instruction_version=3)
        await self.compare(record, {'opencode_permission_mode': 'full_access'})
        await self.compare(record, {'opencode_permission_mode': 'default'})

    async def test_custom_codex_desired_runtime_stays_separate_from_active_owner(self):
        record = self.record()
        record.update(model='active-model', effort='high', codex_provider_revision='active-revision',
                      codex_provider_binding={'endpoint': 'active'}, _codex_provider_removed=False)
        runtime = {**record, 'codex_provider': 'custom', 'model': 'next-model', 'effort': 'low',
                   'codex_provider_revision': 'next-revision', 'codex_provider_binding': {'endpoint': 'next'}}
        await self.compare(record, {'codex_provider': 'custom'}, runtime)
        record['_codex_provider_pending'] = {key: runtime.get(key) for key in server.codex_provider.RUNTIME_FIELDS}
        await self.compare(record, {'title': 'Edited while pending'}, runtime)

    async def test_save_failure_and_cancellation_restore_authorization_and_runtime(self):
        await self.compare(self.record(), {'provider_jobs_access': 'full', 'title': 'Manual'}, fail=True)
        await self.compare(self.record(), {'model': 'gpt-5.5', 'provider_jobs_access': 'full'}, fail=True)
        for cancellation in (False, True):
            store = server.SessionStore()
            store.sessions = {'subject': self.record()}
            store.save = AsyncMock(side_effect=[asyncio.CancelledError() if cancellation else OSError('write failed'), None])
            with self.assertRaises(asyncio.CancelledError if cancellation else OSError):
                await store.update('subject', {'provider_jobs_access': 'full'})
            self.assertEqual(store.sessions['subject']['provider_jobs_access'], 'blocked')
            self.assertEqual(store.save.call_args_list[-1].kwargs, {'durable': True})

    async def test_unknown_private_values_retain_identity_and_never_enter_json_adapter(self):
        store = server.SessionStore()
        private = object()
        record = self.record()
        record['_private_credential'] = private
        store.sessions = {'subject': record}
        store.save = AsyncMock()
        await store.update('subject', {'title': 'Public title', '_unknown': object()})
        self.assertIs(store.sessions['subject'], record)
        self.assertIs(record['_private_credential'], private)
        self.assertNotIn('_unknown', record)

    def test_incomplete_native_operations_fail_before_installing_any_wrappers(self):
        import native_sessions
        import _agentsdock_journal_scan as native
        original = server.SessionStore.update
        with patch.object(native, 'session_model_operations', return_value=[]):
            with self.assertRaisesRegex(ImportError, 'Native session model is incomplete'):
                native_sessions.install(dict(vars(server)))
        self.assertIs(server.SessionStore.update, original)

    def test_permission_vocabularies_match_the_public_request_contract(self):
        import json
        from _agentsdock_journal_scan import session_model_json
        catalog = json.loads(session_model_json('permission_catalog', '{}'))['ok']
        schema = server.UpdateSessionRequest.model_json_schema()['properties']
        for field, allowed in catalog.items():
            choices = {choice for variant in schema[field]['anyOf'] for choice in variant.get('enum', [])}
            self.assertEqual(set(allowed), choices, field)
