"""Differential WebSocket catch-up pages under the optional Rust reader."""
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import agent_server


@unittest.skipUnless(importlib.util.find_spec('_agentsdock_journal_scan'), 'native extension not built')
class RustEventCatchupTests(unittest.TestCase):
    def test_visible_and_legacy_pages_match(self):
        import _agentsdock_journal_scan as native
        if not hasattr(native, 'event_catchup'):
            self.skipTest('native catch-up reader not built')
        with tempfile.TemporaryDirectory(prefix='native-event-catchup-') as directory:
            path = Path(directory) / 'events.jsonl'
            rows = [
                {'seq': 1, 'type': 'turn_started', 'exchange_id': 'x', 'purpose': 'cross_chat_handoff_delivery'},
                {'seq': 2, 'type': 'agent_notification', 'notification_request_id': 'secret'},
                {'seq': 3, 'type': 'raw_event', 'text': 'raw'},
                {'seq': 4, 'type': 'file_uploaded', 'file': {'session_id': 'other'}},
                {'seq': 5, 'type': 'assistant_text', 'text': 'first'},
                {'seq': 6, 'type': 'assistant_text', 'text': 'second'},
            ]
            path.write_text(''.join(json.dumps(row) + '\n' for row in rows))
            with (patch.object(agent_server, 'events_path', return_value=path),
                  patch.object(agent_server, 'fork_internal_run_ids', return_value=set())):
                for visible in (False, True):
                    with self.subTest(visible=visible):
                        pages = []
                        for mode in ('0', '1'):
                            after, offset = 0, 0
                            selected = []
                            with patch.dict(os.environ, {'AGENTSDOCK_RUST_EVENT_CATCHUP': mode}):
                                while after < 6:
                                    events, offset, exhausted = agent_server.read_event_catchup_batch(
                                        'chat', after=after, through=6, offset=offset,
                                        limit=1, visible=visible,
                                    )
                                    selected.extend(events)
                                    self.assertGreater(offset[4], after)
                                    after = offset[4]
                                    if exhausted:
                                        break
                            pages.append((selected, after, exhausted))
                        self.assertEqual(pages[0], pages[1])
                        self.assertEqual(pages[0][1:], (6, True))
                        self.assertNotIn('notification_request_id', json.dumps(pages[1]))
