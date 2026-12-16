"""Differential host boundary for the opt-in Rust event page reader."""
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import agent_server


@unittest.skipUnless(importlib.util.find_spec('_agentsdock_journal_scan'), 'native extension not built')
class RustEventPageTests(unittest.TestCase):
    def test_client_and_visible_pages_match_legacy_projection(self):
        import _agentsdock_journal_scan as native
        if not hasattr(native, 'event_page'):
            self.skipTest('native event page not built')
        with tempfile.TemporaryDirectory(prefix='native-event-page-') as directory:
            path = Path(directory) / 'events.jsonl'
            events = [
                {'seq': 1, 'type': 'turn_started', 'purpose': 'cross_chat_handoff_delivery', 'exchange_id': 'private'},
                {'seq': 2, 'type': 'agent_notification', 'notification_request_id': 'private', 'notification_request_digest': 'private'},
                {'seq': 3, 'type': 'raw_event', 'text': 'private raw'},
                {'seq': 4, 'type': 'job_created', 'job': {'id': 'job'}},
                {'seq': 5, 'type': 'file_uploaded', 'file': {'session_id': 'other'}},
                {'seq': 6, 'type': 'assistant_text', 'text': 'public'},
                {'seq': 7, 'type': 'reasoning_summary', 'text': 'public summary'},
            ]
            path.write_text(''.join(json.dumps(event) + '\n' for event in events))
            with (patch.object(agent_server, 'events_path', return_value=path),
                  patch.object(agent_server, 'fork_internal_run_ids', return_value=set())):
                for reader, extras in (
                    (agent_server.read_client_events_page, [{}]),
                    (agent_server.read_visible_events_page, [{'compact': False}, {'compact': True}]),
                ):
                    for extra in extras:
                        for after, before, limit, tail in (
                            (0, None, 2, False),
                            (0, None, 2, True),
                            (2, 7, 10, False),
                            (7, None, 10, True),
                        ):
                            kwargs = dict(after=after, before=before, limit=limit, tail=tail, **extra)
                            with self.subTest(reader=reader.__name__, kwargs=kwargs):
                                with patch.dict(os.environ, {'AGENTSDOCK_RUST_EVENT_PAGE': '0'}):
                                    legacy = reader('chat', **kwargs)
                                with patch.dict(os.environ, {'AGENTSDOCK_RUST_EVENT_PAGE': '1'}):
                                    actual = reader('chat', **kwargs)
                                self.assertEqual(actual, legacy)
                                self.assertNotIn('notification_request_id', json.dumps(actual))
                                self.assertNotIn('notification_request_digest', json.dumps(actual))
