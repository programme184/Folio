"""Differential session-domain checks. Provider/catalog facts retain their host
owners; these tests do not assert native provider parity or full API cutover.
"""
import copy
import json
import os
import random
import sys
import unittest
from unittest.mock import AsyncMock, patch

import agent_server as server

NATIVE = os.environ.get('AGENTSDOCK_RUST_SESSIONS') == '1'


@unittest.skipUnless(NATIVE, 'native session model not enabled')
class SessionModelTests(unittest.IsolatedAsyncioTestCase):
    def model(self, operation, **payload):
        from _agentsdock_journal_scan import session_model_json
        result = json.loads(session_model_json(operation, json.dumps(payload)))
        if 'error' in result:
            raise ValueError(result['error']['message'])
        return result['ok']

    def test_projection_matches_legacy_and_reuses_existing_objects(self):
        original = server.public_session.__wrapped__
        seed = random.Random(1827)
        for index in range(150):
            backend = seed.choice(['codex', 'claude', 'cursor', 'opencode', 'gemini'])
            raw = {'id': f'chat-{index}', 'title': seed.choice(['New chat', '中文 😀', 'Name']),
                   'backend': backend, 'system_prompt': 'large\n' * 20_000,
                   '_private_credential': object(), '_codex_subagent_limit_applied': object(),
                   'provider_cross_chat_routes': [{'private': 'must not leak'}]}
            choices = {'ask_only': [True, False, None, 1], 'provider_connection': [None, 'default'],
                       'codex_goal': [None, {'status': 'complete', 'updatedAt': 7, 'objective': 'Private objective'}],
                       'subagent_limit': [None, True, 4, 2**90], 'latest_non_job_agent_event_seq': [None, 3, 2**100],
                       '_non_job_agent_event_checkpoint_seq': [None, 20], 'unread_notification_level': [None, 'important'],
                       'latest_notification_level': [None, 'important'], 'session_id': [None, 'provider-session']}
            for key, values in choices.items():
                if seed.choice([True, False]):
                    raw[key] = seed.choice(values)
            raw[object()] = 'Unknown non-string private key'
            for summary in (False, True):
                actual = server.public_session(raw, summary=summary)
                self.assertEqual(actual, original(raw, summary=summary))
                self.assertNotIn('_private_credential', actual)
                self.assertNotIn('provider_cross_chat_routes', actual)
                if not summary:
                    self.assertIs(actual['system_prompt'], raw['system_prompt'])
                    if isinstance(raw.get('codex_goal'), dict):
                        self.assertIs(actual['codex_goal'], raw['codex_goal'])

    def test_all_unicode_scalar_folding_matches_python_baseline(self):
        text = ''.join(chr(code) for code in range(sys.maxunicode + 1) if not 0xD800 <= code <= 0xDFFF)
        self.assertEqual(self.model('casefold', text=text), text.casefold())

    def test_integer_cursor_policy_keeps_unbounded_and_unicode_values(self):
        values = [0, -2, True, False, 2**130, -(2**140), 2.9, -2.9, 1e40, '\u2003+١٢_٣\u2003', '-００９']
        for value in values:
            with self.subTest(value=value):
                self.assertEqual(self.model('integer', value=value), int(value))
        for value in ('', '1__2', '_2', '2_', '2.0', '1\u001c', None, [], {}):
            with self.subTest(value=value), self.assertRaises(ValueError):
                self.model('integer', value=value)

    def test_private_looking_json_keys_do_not_change_value_types(self):
        with self.assertRaises(ValueError):
            self.model('integer', value={'$serde_json::private::Number': '123'})

    async def test_read_cursor_patch_preserves_identity_and_notification_cutoff(self):
        store = server.SessionStore()
        store.save = AsyncMock()
        record = {'id': 'read', 'latest_agent_event_seq': 2**100, 'last_read_agent_event_seq': 2**99,
                  'unread_notification_seq': 2**100 + 1, 'unread_notification_level': 'important',
                  '_private': object()}
        store.sessions = {'read': record}
        result = await store.mark_read('read', 2**100)
        self.assertIs(result, record)
        self.assertIn('unread_notification_level', record)
        await store.mark_read('read', 2**100 + 1)
        self.assertEqual(record['latest_agent_event_seq'], 2**100 + 1)
        self.assertNotIn('unread_notification_level', record)
        await store.mark_unread('read')
        self.assertEqual(record['last_read_agent_event_seq'], 2**100)
        self.assertTrue(record['manual_unread'])
        await store.mark_read('read', 2)
        self.assertEqual(record['last_read_agent_event_seq'], 2**100)
        self.assertFalse(record['manual_unread'])

    async def test_backend_fence_refuses_misowned_first_turn(self):
        store = server.SessionStore()
        store.save = AsyncMock()
        record = {'id': 'locked', 'backend': 'codex'}
        store.sessions = {'locked': record}
        with self.assertRaises(server.HTTPException) as failed:
            await store.mark_backend_started('locked', 'claude')
        self.assertEqual(failed.exception.status_code, 409)
        self.assertNotIn('backend_locked', record)
        await store.mark_backend_started('locked', 'codex')
        self.assertTrue(record['backend_locked'])
        await store.mark_backend_started('locked', 'codex')
        store.save.assert_awaited_once()

    async def test_ordering_replay_matches_original_mutations(self):
        seed = random.Random(9182)
        for _ in range(30):
            data = {f'chat-{i}': {'id': f'chat-{i}', 'folder': seed.choice(['General', 'Straße', 'STRASSE', 'Σ', 'ς', '😀']),
                                'pinned': seed.choice([True, False]), 'archived': False, 'sort_order': seed.randint(-30, 30),
                                'created_at': '2026-01-01T00:00:00Z'} for i in range(20)}
            native, legacy = server.SessionStore(), server.SessionStore()
            native.sessions, legacy.sessions = copy.deepcopy(data), copy.deepcopy(data)
            native.save = AsyncMock()
            legacy.save = AsyncMock()
            sid = seed.choice(list(data))
            with patch.object(server, 'now_iso', return_value='2099-01-01T00:00:00Z'):
                await native.reorder(sid, direction='down')
                with patch.object(server, 'sorted_sessions', server.sorted_sessions.__wrapped__):
                    await server.SessionStore.reorder.__wrapped__(legacy, sid, direction='down')
            self.assertEqual(native.sessions, legacy.sessions)
            self.assertEqual(native.save.await_count, legacy.save.await_count)
