"""Isolated HTTP contract for the native public health migration gate."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen


SERVER = os.environ.get('AGENTSDOCK_NATIVE_SERVER_BINARY')


@unittest.skipUnless(SERVER, 'native server binary not built')
class NativePublicHealthTests(unittest.TestCase):
    def test_ordinary_credentials_and_truthful_readiness(self):
        previous = os.umask(0o077)
        self.addCleanup(os.umask, previous)
        with tempfile.TemporaryDirectory(prefix='native-public-health-') as directory:
            state = Path(directory) / 'state'
            state.mkdir(mode=0o700)
            process = subprocess.Popen([
                SERVER, 'serve', '--state-dir', str(state),
            ], env={**os.environ, 'AGENTSDOCK_AGENT_TOKEN': 'isolated-test-token'},
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            try:
                line = process.stdout.readline()
                self.assertTrue(line, 'native server exited before listening')
                origin = 'http://' + json.loads(line)['address']
                health = origin + '/api/health'
                sessions = origin + '/api/sessions'
                admin = origin + '/api/admin/codex/goals'
                with self.assertRaises(HTTPError) as denied:
                    urlopen(health, timeout=5)
                self.assertEqual(denied.exception.code, 401)
                with self.assertRaises(HTTPError) as denied_sessions:
                    urlopen(sessions, timeout=5)
                self.assertEqual(denied_sessions.exception.code, 401)
                with urlopen(Request(sessions, headers={
                    'X-AgentsDock-Token': 'isolated-test-token',
                }), timeout=5) as empty:
                    self.assertEqual(json.load(empty), {'sessions': []})
                for url, headers in (
                    (health, {'Authorization': 'Bearer isolated-test-token'}),
                    (health, {'X-AgentsDock-Token': 'isolated-test-token'}),
                    (health, {'X-ZenithDock-Token': 'isolated-test-token'}),
                    (health + '?token=isolated-test-token', {}),
                ):
                    with self.subTest(headers=headers, url=url):
                        with self.assertRaises(HTTPError) as unavailable:
                            urlopen(Request(url, headers=headers), timeout=5)
                        self.assertEqual(unavailable.exception.code, 503)
                        body = json.load(unavailable.exception)
                        self.assertEqual(body['ok'], False)
                        self.assertEqual(body['client_api_ready'], False)
                        self.assertEqual(body['chat_readiness']['ready'], False)
                for url, headers in (
                    (admin, {'Authorization': 'Bearer isolated-test-token'}),
                    (admin + '?token=isolated-test-token', {}),
                ):
                    with self.assertRaises(HTTPError) as rejected:
                        urlopen(Request(url, headers=headers), timeout=5)
                    self.assertEqual(rejected.exception.code, 401)
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGTERM)
                self.assertEqual(process.wait(timeout=10), 0)
                process.stdout.close()
                process.stderr.close()

    def test_nonempty_registry_fails_closed_until_runtime_facts_exist(self):
        previous = os.umask(0o077)
        self.addCleanup(os.umask, previous)
        with tempfile.TemporaryDirectory(prefix='native-public-sessions-') as directory:
            state = Path(directory) / 'state'
            state.mkdir(mode=0o700)
            (state / 'sessions.json').write_text(json.dumps({
                'fresh': {'id': 'fresh', 'backend': 'codex',
                          'title': 'Fresh', 'sort_order': 1000},
                'chat': {'id': 'chat', 'backend': 'codex',
                         'codex_thread_id': 'live-thread', 'sort_order': 2000,
                         '_private_authority': 'must-not-leak'},
            }))
            process = subprocess.Popen([
                SERVER, 'serve', '--state-dir', str(state),
            ], env={**os.environ, 'AGENTSDOCK_AGENT_TOKEN': 'isolated-test-token'},
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            try:
                line = process.stdout.readline()
                self.assertTrue(line, 'native server exited before listening')
                url = 'http://' + json.loads(line)['address'] + '/api/sessions'
                for suffix in ('', '?summary=true'):
                    with self.subTest(suffix=suffix):
                        with self.assertRaises(HTTPError) as unavailable:
                            urlopen(Request(url + suffix, headers={
                                'X-AgentsDock-Token': 'isolated-test-token',
                            }), timeout=5)
                        self.assertEqual(unavailable.exception.code, 503)
                        self.assertNotIn('must-not-leak', unavailable.exception.read().decode())
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGTERM)
                self.assertEqual(process.wait(timeout=10), 0)
                process.stdout.close()
                process.stderr.close()

    def test_pristine_codex_summary_uses_public_projection(self):
        previous = os.umask(0o077)
        self.addCleanup(os.umask, previous)
        with tempfile.TemporaryDirectory(prefix='native-public-pristine-') as directory:
            state = Path(directory) / 'state'
            state.mkdir(mode=0o700)
            rows = {
                'later': {'id': 'later', 'backend': 'codex', 'title': 'Later',
                          'sort_order': 2000, 'model': 'model-b',
                          '_private_authority': 'must-not-leak'},
                'first': {'id': 'first', 'backend': 'codex', 'title': 'New chat',
                          'sort_order': 1000, 'model': 'model-a',
                          'latest_event_seq': 1, 'latest_event_type': 'session_created',
                          'latest_event_at': '2026-12-12T00:00:00Z',
                          '_empty_chat_cleanup': {'version': 1, 'dismissed_by': {}}},
            }
            (state / 'sessions.json').write_text(json.dumps(rows))
            first_events = state / 'sessions' / 'first'
            first_events.mkdir(parents=True, mode=0o700)
            (first_events / 'events.jsonl').write_text(json.dumps({
                'seq': 1, 'session_id': 'first', 'type': 'session_created',
            }) + '\n')
            process = subprocess.Popen([
                SERVER, 'serve', '--state-dir', str(state),
            ], env={**os.environ, 'AGENTSDOCK_AGENT_TOKEN': 'isolated-test-token'},
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            try:
                line = process.stdout.readline()
                self.assertTrue(line, 'native server exited before listening')
                url = 'http://' + json.loads(line)['address'] + '/api/sessions'
                headers = {'X-AgentsDock-Token': 'isolated-test-token'}
                with urlopen(Request(url + '?summary=true', headers=headers), timeout=5) as response:
                    raw = response.read().decode()
                    listed = json.loads(raw)['sessions']
                self.assertEqual([row['id'] for row in listed], ['first', 'later'])
                self.assertEqual([row['model'] for row in listed], ['model-a', 'model-b'])
                self.assertEqual(listed[0]['codex_provider'], 'default')
                self.assertEqual(listed[0]['codex_provider_control']['requested_model'], 'model-a')
                self.assertEqual(listed[0]['subagent_limit_control'], {'supported': True})
                self.assertEqual(listed[0]['empty_chat_cleanup'], 'client-v1')
                self.assertNotIn('must-not-leak', raw)
                for row, public in zip((rows['first'], rows['later']), listed):
                    reference = subprocess.run([
                        sys.executable, '-c',
                        'import agent_server,json,sys; '
                        'print(json.dumps(agent_server.public_session('
                        'json.load(sys.stdin),summary=True)))',
                    ], input=json.dumps(row), text=True, capture_output=True, check=True,
                        env={**os.environ, 'PYTHONPATH': str(Path(__file__).resolve().parents[1])})
                    self.assertEqual(public, json.loads(reference.stdout))
                with urlopen(Request(url, headers=headers), timeout=5) as response:
                    self.assertEqual([s['id'] for s in json.load(response)['sessions']], ['first', 'later'])
                with urlopen(Request(url + '/later?page_mode=semantic', headers=headers), timeout=5) as response:
                    detail = json.load(response)
                self.assertEqual(detail['session']['id'], 'later')
                self.assertEqual(detail['events'], [])
                self.assertEqual(detail['queued_turns'], [])
                self.assertEqual(detail['semantic_total'], 0)
                self.assertEqual(detail['event_count'], 0)
                self.assertNotIn('_private_authority', detail['session'])
                reference = subprocess.run([
                    sys.executable, '-c',
                    'import agent_server,json,sys; '
                    'print(json.dumps(agent_server.public_session(json.load(sys.stdin))))',
                ], input=json.dumps(rows['later']), text=True, capture_output=True, check=True,
                    env={**os.environ, 'PYTHONPATH': str(Path(__file__).resolve().parents[1])})
                expected = json.loads(reference.stdout)
                self.assertEqual(detail['session'], expected, {
                    key: (detail['session'].get(key), expected.get(key))
                    for key in detail['session'].keys() | expected.keys()
                    if detail['session'].get(key) != expected.get(key)
                })
                with urlopen(Request(url + '/first', headers=headers), timeout=5) as response:
                    created_detail = json.load(response)
                self.assertEqual(created_detail['session']['id'], 'first')
                self.assertEqual(created_detail['event_count'], 1)
                self.assertEqual(created_detail['events'][0]['type'], 'session_created')
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGTERM)
                self.assertEqual(process.wait(timeout=10), 0)
                process.stdout.close()
                process.stderr.close()

    def test_creation_event_evidence_fails_closed(self):
        previous = os.umask(0o077)
        self.addCleanup(os.umask, previous)
        for evidence in ('missing', 'extra', 'foreign'):
            with self.subTest(evidence=evidence), tempfile.TemporaryDirectory(
                prefix='native-public-event-proof-'
            ) as directory:
                state = Path(directory) / 'state'
                state.mkdir(mode=0o700)
                (state / 'sessions.json').write_text(json.dumps({
                    'chat': {'id': 'chat', 'backend': 'codex', 'title': 'New chat',
                             'sort_order': 1000, 'latest_event_seq': 1,
                             'latest_event_type': 'session_created'},
                }))
                if evidence != 'missing':
                    folder = state / 'sessions' / 'chat'
                    folder.mkdir(parents=True, mode=0o700)
                    first = {'seq': 1, 'session_id': 'other' if evidence == 'foreign' else 'chat',
                             'type': 'session_created'}
                    content = json.dumps(first) + '\n'
                    if evidence == 'extra':
                        content += json.dumps({'seq': 2, 'session_id': 'chat',
                                               'type': 'turn_started'}) + '\n'
                    (folder / 'events.jsonl').write_text(content)
                process = subprocess.Popen([
                    SERVER, 'serve', '--state-dir', str(state),
                ], env={**os.environ, 'AGENTSDOCK_AGENT_TOKEN': 'isolated-test-token'},
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                try:
                    line = process.stdout.readline()
                    self.assertTrue(line, 'native server exited before listening')
                    url = 'http://' + json.loads(line)['address'] + '/api/sessions?summary=true'
                    with self.assertRaises(HTTPError) as unavailable:
                        urlopen(Request(url, headers={
                            'X-AgentsDock-Token': 'isolated-test-token',
                        }), timeout=5)
                    self.assertEqual(unavailable.exception.code, 503)
                finally:
                    if process.poll() is None:
                        process.send_signal(signal.SIGTERM)
                    self.assertEqual(process.wait(timeout=10), 0)
                    process.stdout.close()
                    process.stderr.close()
