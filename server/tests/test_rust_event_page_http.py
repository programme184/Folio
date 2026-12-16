"""Real isolated HTTP request through the opt-in Rust REST event reader."""
import importlib.util
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen


@unittest.skipUnless(importlib.util.find_spec('_agentsdock_journal_scan'), 'native extension not built')
class RustEventPageHTTPTests(unittest.TestCase):
    def test_session_detail_preserves_auth_and_redacts_events(self):
        with tempfile.TemporaryDirectory(prefix='native-event-page-http-') as directory:
            root = Path(directory)
            home, state = root / 'home', root / 'state'
            home.mkdir(mode=0o700)
            state.mkdir(mode=0o700)
            (state / 'sessions.json').write_text(json.dumps({
                'chat': {'id': 'chat', 'title': 'Disposable chat', 'backend': 'codex',
                         'cwd': str(root), 'created_at': '2026-12-12T00:00:00Z',
                         'updated_at': '2026-12-12T00:00:00Z'},
            }))
            events = state / 'sessions' / 'chat' / 'events.jsonl'
            events.parent.mkdir(parents=True)
            events.write_text(''.join(json.dumps(event) + '\n' for event in (
                {'seq': 1, 'type': 'turn_started', 'purpose': 'cross_chat_handoff_delivery',
                 'exchange_id': 'private'},
                {'seq': 2, 'type': 'agent_notification', 'notification_request_id': 'private',
                 'notification_request_digest': 'private'},
                {'seq': 3, 'type': 'assistant_text', 'text': 'Disposable answer'},
            )))
            with socket.socket() as reservation:
                reservation.bind(('127.0.0.1', 0))
                port = reservation.getsockname()[1]
            env = {
                'HOME': str(home), 'PATH': '/usr/bin:/bin', 'LANG': 'C.UTF-8',
                'PYTHONPATH': os.environ['PYTHONPATH'],
                'AGENTSDOCK_STATE_DIR': str(state),
                'AGENTS_SERVER_CONFIG_DIR': str(root / 'config'),
                'AGENTSDOCK_AGENT_TOKEN': 'synthetic-page-token',
                'AGENTSDOCK_RUST_EVENT_PAGE': '1',
                'AGENTSDOCK_TEAM_HUB_MODE': 'disabled',
                'AGENTSDOCK_DISABLE_ANALYTICS': '1',
            }
            log = (root / 'server.log').open('w+')
            process = subprocess.Popen([
                sys.executable, str(Path(__file__).resolve().parents[1] / 'agent_server.py'),
                'serve', '--bind', '127.0.0.1', '--port', str(port),
            ], env=env, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
            try:
                base = f'http://127.0.0.1:{port}'
                deadline = time.monotonic() + 25
                while True:
                    if process.poll() is not None:
                        log.seek(0)
                        self.fail('isolated server exited: ' + log.read()[-3000:])
                    try:
                        with urlopen(Request(base + '/api/health', headers={
                            'Authorization': 'Bearer synthetic-page-token',
                        }), timeout=2) as response:
                            self.assertEqual(json.load(response)['ok'], True)
                        break
                    except (URLError, TimeoutError):
                        if time.monotonic() > deadline:
                            self.fail('isolated server did not become healthy')
                        time.sleep(.1)
                target = base + '/api/sessions/chat?after=0&limit=2&tail=false&visible=false'
                with self.assertRaises(HTTPError) as denied:
                    urlopen(target, timeout=5)
                self.assertEqual(denied.exception.code, 401)
                with urlopen(Request(target, headers={
                    'Authorization': 'Bearer synthetic-page-token',
                }), timeout=5) as response:
                    self.assertEqual(response.status, 200)
                    body = json.load(response)
                self.assertEqual([event['seq'] for event in body['events']], [2, 3])
                self.assertEqual(body['latest_seq'], 3)
                self.assertEqual(body['event_count'], 2)
                self.assertEqual(body['events_omitted_after'], 0)
                self.assertNotIn('notification_request_id', body['events'][0])
                self.assertNotIn('notification_request_digest', body['events'][0])
            finally:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGTERM)
                self.assertIn(process.wait(timeout=10), (0, -signal.SIGTERM))
                log.close()
