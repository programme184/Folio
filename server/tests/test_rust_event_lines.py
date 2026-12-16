"""Native complete-line framing for the semantic timeline index."""
import importlib.util
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import agent_server


@unittest.skipUnless(importlib.util.find_spec('_agentsdock_journal_scan'), 'native extension not built')
class RustEventLinesTests(unittest.TestCase):
    def test_semantic_page_uses_native_framing_when_enabled(self):
        import _agentsdock_journal_scan as native
        if not hasattr(native, 'event_lines_fd'):
            self.skipTest('native event framing not built')
        with tempfile.TemporaryDirectory(prefix='native-semantic-page-') as directory:
            path = Path(directory) / 'events.jsonl'
            path.write_bytes(
                b'{"seq":1,"type":"turn_started","run_id":"run","prompt":"Question"}\n'
                b'{"seq":2,"type":"assistant_text","run_id":"run","text":"Answer"}\n'
                b'{"seq":3,"type":"turn_finished","run_id":"run"}\n'
            )
            with patch.object(agent_server, 'events_path', return_value=path):
                agent_server.TIMELINE_INDEX_CACHE.clear()
                with patch.dict(os.environ, {'AGENTSDOCK_RUST_SEMANTIC_FRAMING': '0'}):
                    legacy = agent_server.read_semantic_timeline_page('native-framing-chat', limit=10)
                agent_server.TIMELINE_INDEX_CACHE.clear()
                with (patch.dict(os.environ, {'AGENTSDOCK_RUST_SEMANTIC_FRAMING': '1'}),
                      patch.object(native, 'event_lines_fd', wraps=native.event_lines_fd) as framed):
                    page = agent_server.read_semantic_timeline_page('native-framing-chat', limit=10)
            self.assertGreaterEqual(framed.call_count, 2)
            self.assertEqual(page, legacy)
            self.assertEqual(page['latest_seq'], 3)
            agent_server.TIMELINE_INDEX_CACHE.clear()

    def test_complete_lines_and_incomplete_tail(self):
        import _agentsdock_journal_scan as native
        if not hasattr(native, 'event_lines_fd'):
            self.skipTest('native event framing not built')
        with tempfile.TemporaryDirectory(prefix='native-semantic-lines-') as directory:
            path = Path(directory) / 'events.jsonl'
            path.write_bytes(b'{"seq":1}\n\n{"seq":2}\n{"seq":3}')
            with path.open('rb') as source:
                self.assertEqual(list(native.event_lines_fd(source.fileno(), 0)),
                                 [b'{"seq":1}\n', b'\n', b'{"seq":2}\n'])
                self.assertEqual(list(native.event_lines_fd(source.fileno(), 0, False)),
                                 [b'{"seq":1}\n', b'\n', b'{"seq":2}\n', b'{"seq":3}'])
                self.assertEqual(list(native.event_lines_fd(source.fileno(), 10)),
                                 [b'\n', b'{"seq":2}\n'])

    def test_duplicated_descriptor_survives_path_replacement(self):
        import _agentsdock_journal_scan as native
        if not hasattr(native, 'event_lines_fd'):
            self.skipTest('native event framing not built')
        with tempfile.TemporaryDirectory(prefix='native-semantic-generation-') as directory:
            path = Path(directory) / 'events.jsonl'
            path.write_bytes(b'{"seq":1}\n')
            with path.open('rb') as source:
                lines = native.event_lines_fd(source.fileno(), 0)
                replacement = path.with_name('replacement')
                replacement.write_bytes(b'{"seq":2}\n')
                os.replace(replacement, path)
                self.assertEqual(list(lines), [b'{"seq":1}\n'])
            self.assertEqual(path.read_bytes(), b'{"seq":2}\n')
