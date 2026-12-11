"""Exercise Python and Rust unread ownership against the same journal/state."""
import copy
import importlib.util
import json
import os
from pathlib import Path
import random
import tempfile
import unittest
from unittest.mock import patch

import session_unread as unread


@unittest.skipUnless(importlib.util.find_spec('_agentsdock_journal_scan'), 'native extension not built')
class NativeUnreadDifferentialTests(unittest.TestCase):
    def project(self, initial, events, native):
        state = copy.deepcopy(initial)
        with patch.dict(os.environ, {'AGENTSDOCK_RUST_JOURNAL_SCAN': str(int(native))}):
            for event in events:
                unread.project_event(state, event, visible=event['type'] in {'assistant_text', 'turn_finished'}, run_metadata={})
                state['latest_event_seq'] = event['seq']
        return state

    def recover(self, path, state, native):
        with patch.dict(os.environ, {'AGENTSDOCK_RUST_JOURNAL_SCAN': str(int(native))}):
            return unread.recover_projection(
                path, state,
                visible=lambda kind, event: kind in {'assistant_text', 'turn_finished'},
                resume_offset=lambda path, seq: 0,
                prior_events=lambda: reversed([json.loads(line) for line in path.read_bytes().splitlines()]),
                cancelled=lambda: False,
            )

    def test_generated_run_provenance_live_and_restart(self):
        rng = random.Random(127)
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'events.jsonl'
            for iteration in range(50):
                events = []
                for seq in range(1, 100):
                    row = {'seq': seq, 'type': rng.choice(['turn_started', 'assistant_text', 'job_ran', 'turn_finished']),
                           'run_id': rng.choice(['human', 'job', 'reused', 'import_history', '']), 'text': 'visible'}
                    if rng.randrange(9) == 0: row['job_id'] = 'schedule'
                    if rng.randrange(13) == 0: row['imported'] = True
                    events.append(row)
                initial = {} if iteration % 2 else {unread.COUNTER: 0, unread.CHECKPOINT: 0}
                self.assertEqual(self.project(initial, events, False), self.project(initial, events, True))
                path.write_text(''.join(json.dumps(e)+'\n' for e in events[:50]))
                python = self.recover(path, {}, False)
                native = self.recover(path, {}, True)
                self.assertEqual(python, native)
                with path.open('a') as out:
                    out.write(''.join(json.dumps(e)+'\n' for e in events[50:]))
                self.assertEqual(self.recover(path, python, False), self.recover(path, native, True))

    def test_unbounded_sequence_numbers_and_read_flags_survive(self):
        seq = 2 ** 100
        initial = {unread.COUNTER: 0, unread.CHECKPOINT: 0, 'manual_unread': True, 'last_read_agent_event_seq': 8}
        events = [{'seq': seq, 'type': 'assistant_text', 'run_id': '', 'text': 'huge cursor'}]
        self.assertEqual(self.project(initial, events, False), self.project(initial, events, True))

    def test_recovery_cancellation_is_not_partial_success(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'events.jsonl'
            path.write_text(json.dumps({'seq': 2, 'type': 'assistant_text', 'run_id': 'unresolved'})+'\n')
            for native in (False, True):
                with patch.dict(os.environ, {'AGENTSDOCK_RUST_JOURNAL_SCAN': str(int(native))}):
                    calls = iter([False, True])
                    with self.assertRaises(InterruptedError):
                        unread.recover_projection(path, {}, visible=lambda *args: True,
                            resume_offset=lambda *args: 0,
                            prior_events=lambda: iter([{'seq': 1, 'type': 'turn_started', 'run_id': 'unresolved'}]),
                            cancelled=lambda: next(calls))
