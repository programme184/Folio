"""Real public HTTP -> Rust send receipts -> isolated Codex CLI."""
import base64
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
from threading import Event
import time
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from codex_provider import ProviderStore
from server.tests.native_responses_fixture import KEY, REPLY, ResponsesFixture
from websockets.sync.client import connect

SERVER = os.environ.get('AGENTSDOCK_NATIVE_SERVER_BINARY')
CODEX = os.environ.get('AGENTSDOCK_NATIVE_CODEX_BINARY')


@unittest.skipUnless(SERVER and CODEX, 'native server and real Codex CLI not configured')
class NativePublicTurnHttpTests(unittest.TestCase):
    def test_receipt_and_successor(self):
        previous = os.umask(0o077)
        self.addCleanup(os.umask, previous)
        gate = Event()
        with tempfile.TemporaryDirectory(prefix='native-public-turn-') as directory, ResponsesFixture(gate=gate) as model:
            root = Path(directory)
            state = root / 'state'
            state.mkdir(mode=0o700)
            codex_home = root / 'home' / '.codex'
            codex_home.mkdir(parents=True, mode=0o700)
            ProviderStore(state / 'admin' / 'codex-provider').save({
                'base_url': model.url, 'api_key': KEY, 'model': 'gpt-5.5',
            })
            env = {**os.environ, 'AGENTSDOCK_AGENT_TOKEN': 'isolated-turn-token',
                   'AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND': '1'}
            server_args = [
                SERVER, 'serve', '--state-dir', str(state),
                '--codex-bin', str(Path(CODEX).resolve()), '--codex-home', str(codex_home),
            ]
            with subprocess.Popen(
                server_args, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            ) as server:
                try:
                    self.assertTrue(select.select([server.stdout], [], [], 15)[0])
                    line = server.stdout.readline()
                    self.assertTrue(line, 'agentsd failed to listen')
                    origin = 'http://' + json.loads(line)['address']

                    def call(path, body=None, authorized=True, method=None):
                        headers = {'Content-Type': 'application/json'}
                        if authorized:
                            headers['X-AgentsDock-Token'] = 'isolated-turn-token'
                        request = Request(origin + path, headers=headers, method=method,
                                          data=None if body is None else json.dumps(body).encode())
                        try:
                            with urlopen(request, timeout=15) as response:
                                return response.status, json.load(response)
                        except HTTPError as response:
                            with response:
                                return response.code, json.load(response)

                    status, created = call('/api/sessions', {
                        'backend': 'codex', 'codex_provider': 'custom', 'cwd': directory,
                        'codex_sandbox_mode': 'read-only', 'provider_jobs_access': 'blocked',
                    })
                    self.assertEqual(status, 200, created)
                    session = created['session']['id']
                    detail = '/api/sessions/' + session
                    path = detail + '/turns'
                    endpoint = origin.replace('http://', 'ws://') + '/api/sessions/' + session + '/events'
                    token = base64.urlsafe_b64encode(b'isolated-turn-token').decode().rstrip('=')
                    protocols = ['agentsdock-events-v1', 'agentsdock-token.' + token]
                    stream = connect(endpoint + '?liveness=true', subprotocols=protocols)
                    self.addCleanup(stream.close)
                    self.assertEqual(stream.subprotocol, 'agentsdock-events-v1')
                    self.assertEqual(json.loads(stream.recv(timeout=5))['type'], 'session_created')
                    self.assertEqual(json.loads(stream.recv(timeout=5))['phase'], 'ready')
                    body = {'client_request_id': 'request_first', 'prompt': 'Public Codex café 🧪',
                            'file_ids': [], 'client_capabilities': ['codex_interactive_v1']}
                    self.assertEqual(call(path, body, authorized=False)[0], 401)
                    self.assertEqual(call(path, {**body, 'file_ids': ['other-file']})[0], 422)
                    self.assertEqual(call(path, {**body, 'chat_references': [{'target_session_id': 'other'}]})[0], 422)
                    status, first = call(path, body)
                    self.assertEqual(status, 200, first)
                    self.assertFalse(first['queued'])
                    self.assertEqual(first['session']['id'], session)
                    self.assertNotIn(KEY, json.dumps(first))
                    self.assertTrue(model.entered.wait(5))
                    started = json.loads(stream.recv(timeout=5))
                    self.assertEqual((started['seq'], started['type'], started['run_id']),
                                     (2, 'turn_started', first['run_id']))
                    summary = call('/api/sessions?summary=true')
                    self.assertEqual(summary[0], 200)
                    self.assertEqual(summary[1]['sessions'][0]['id'], session)
                    self.assertEqual(summary[1]['sessions'][0]['codex_thread_status']['type'], 'active')
                    status, opened = call(detail + '?page_mode=semantic&limit=1')
                    self.assertEqual(status, 200, opened)
                    self.assertEqual(opened['session']['latest_event_seq'], 2)
                    self.assertEqual(opened['events'], [started])
                    self.assertEqual(call(path, body)[1]['run_id'], first['run_id'])
                    self.assertEqual(call(path, {**body, 'prompt': 'Conflict'})[0], 409)
                    self.assertEqual(len(model.requests), 1)
                    followup = {**body, 'client_request_id': 'request_second',
                                'prompt': 'Follow up in the same thread'}
                    code, queued = call(path, followup)
                    self.assertEqual(code, 200, queued)
                    self.assertTrue(queued['queued'])
                    self.assertEqual(queued['position'], 1)
                    self.assertEqual(call(path, followup)[1]['queued_id'], queued['queued_id'])
                    pending = call(detail)[1]['queued_turns']
                    self.assertEqual([item['queued_id'] for item in pending], [queued['queued_id']])
                    self.assertEqual(len(model.requests), 1)
                    accepted_file = state / 'sessions' / session / 'turn-receipts' / 'request_first.json'
                    oracle = subprocess.run([
                        sys.executable, '-c', 'import agent_server,hashlib,json,sys; '
                        'req=agent_server.TurnRequest.model_validate(json.load(sys.stdin)); '
                        'print(hashlib.sha256(json.dumps(req.model_dump(mode="json"),sort_keys=True,'
                        'separators=(",",":")).encode()).hexdigest())',
                    ], input=json.dumps(body), text=True, capture_output=True, check=True,
                        env={**env, 'AGENTSDOCK_STATE_DIR': str(root / 'oracle')})
                    self.assertEqual(json.loads(accepted_file.read_text())['fingerprint'], oracle.stdout.strip())
                    stream.close()
                    with connect(endpoint + '?after=1&liveness=true', subprotocols=protocols) as resumed:
                        self.assertEqual(json.loads(resumed.recv(timeout=5)), started)
                        queued_event = json.loads(resumed.recv(timeout=5))
                        self.assertEqual((queued_event['seq'], queued_event['type'], queued_event['queued_id']),
                                         (3, 'turn_queued', queued['queued_id']))
                        self.assertEqual(json.loads(resumed.recv(timeout=5))['phase'], 'ready')
                        gate.set()
                        answer = json.loads(resumed.recv(timeout=5))
                        terminal = json.loads(resumed.recv(timeout=5))
                        self.assertEqual((answer['seq'], answer['type'], answer['text']),
                                         (4, 'assistant_text', REPLY))
                        self.assertEqual((terminal['seq'], terminal['type'], terminal['run_id']),
                                         (5, 'turn_finished', first['run_id']))

                    deadline = time.monotonic() + 10
                    while time.monotonic() < deadline:
                        code, page = call(detail + '?page_mode=semantic&limit=1')
                        if code == 200 and page['latest_seq'] == 8:
                            break
                        time.sleep(.02)
                    self.assertEqual(page['latest_seq'], 8, page)
                    self.assertEqual(page['semantic_total'], 3)
                    self.assertEqual(page['next_semantic_before'], 6)
                    self.assertEqual([event['seq'] for event in page['events']], [6, 7, 8])
                    self.assertEqual(page['events'][0]['queued_id'], queued['queued_id'])
                    self.assertEqual(page['events'][-1]['result_text'], REPLY)
                    self.assertEqual(page['queued_turns'], [])
                    self.assertEqual(call(path, followup)[1]['queued_id'], queued['queued_id'])
                    _, previous = call(detail + '?page_mode=semantic&limit=1&semantic_before=6')
                    self.assertEqual([event['seq'] for event in previous['events']], [2, 4, 5])
                    with connect(endpoint + '?after=5&liveness=true', subprotocols=protocols) as settled:
                        following = [json.loads(settled.recv(timeout=5)) for _ in range(3)]
                        self.assertEqual([(event['seq'], event['type']) for event in following],
                                         [(6, 'turn_started'), (7, 'assistant_text'), (8, 'turn_finished')])
                        self.assertEqual(json.loads(settled.recv(timeout=5))['phase'], 'ready')
                    self.assertEqual(len(model.requests), 2)
                    self.assertIn(body['prompt'], json.dumps(model.requests[1], ensure_ascii=False))
                    self.assertEqual(call('/api/health')[0], 503)
                    server.terminate()
                    self.assertEqual(server.wait(timeout=15), 0)
                    with subprocess.Popen(
                        server_args, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                    ) as reopened:
                        try:
                            self.assertTrue(select.select([reopened.stdout], [], [], 15)[0])
                            address = json.loads(reopened.stdout.readline())['address']
                            replay = f'ws://{address}/api/sessions/{session}/events?after=2&liveness=true'
                            with connect(replay, subprotocols=protocols) as cold:
                                recovered = [json.loads(cold.recv(timeout=5)) for _ in range(6)]
                                self.assertEqual(recovered, [queued_event, answer, terminal, *following])
                                self.assertEqual(json.loads(cold.recv(timeout=5))['phase'], 'ready')
                            self.assertEqual(len(model.requests), 2)
                            origin = 'http://' + address
                            status, settled = call(detail)
                            self.assertEqual(status, 200, settled)
                            self.assertEqual(settled['latest_seq'], 8)
                            gate.clear()
                            other_chats = []
                            for name in ('Stop this chat', 'Leave this chat running'):
                                code, chat = call('/api/sessions', {
                                    'backend': 'codex', 'codex_provider': 'custom', 'cwd': directory,
                                    'codex_sandbox_mode': 'read-only', 'provider_jobs_access': 'blocked',
                                })
                                self.assertEqual(code, 200, chat)
                                other_path = '/api/sessions/' + chat['session']['id']
                                code, accepted = call(other_path + '/turns', {**body, 'prompt': name})
                                self.assertEqual(code, 200, accepted)
                                other_chats.append(other_path)
                            deadline = time.monotonic() + 5
                            while len(model.requests) < 4 and time.monotonic() < deadline:
                                time.sleep(.02)
                            self.assertEqual(len(model.requests), 4)
                            original_path = other_chats[0]
                            queued_a = call(original_path + '/turns', {
                                **body, 'client_request_id':'queued_edit_first', 'prompt':'Original queued text',
                            })[1]
                            queued_b = call(original_path + '/turns', {
                                **body, 'client_request_id':'queued_remove_next', 'prompt':'Remove this queued text',
                            })[1]
                            a, b = [original_path + '/queue/' + entry['queued_id'] for entry in (queued_a, queued_b)]
                            self.assertEqual(call(a, {'prompt':'Edited paused message','expected_message_revision':0}, method='PATCH')[0], 200)
                            self.assertEqual(call(a, {'prompt':'Stale edit','expected_message_revision':0}, method='PATCH')[0], 409)
                            self.assertEqual(call(b + '/move', {'direction':'up','expected_adjacent_queued_id':'stale'})[0], 409)
                            self.assertEqual(call(b + '/move', {'direction':'up','expected_adjacent_queued_id':queued_a['queued_id']})[0], 200)
                            listed = call(original_path + '?page_mode=semantic&limit=1')[1]['queued_turns']
                            self.assertEqual([item['queued_id'] for item in listed],
                                             [queued_b['queued_id'], queued_a['queued_id']])
                            self.assertEqual(call(b, method='DELETE')[0], 200)
                            self.assertEqual(call(other_chats[0] + '/stop', {}),
                                             (200, {'ok': True, 'stopped': True, 'pending': False}))
                            _, stopped_page = call(other_chats[0])
                            self.assertTrue(stopped_page['events'][-1]['stopped'])
                            self.assertEqual([(item['prompt'], item['paused']) for item in stopped_page['queued_turns']],
                                             [('Edited paused message', True)])
                            _, running_page = call(other_chats[1])
                            self.assertEqual(running_page['events'][-1]['type'], 'turn_started')
                            gate.set()
                            deadline = time.monotonic() + 5
                            while time.monotonic() < deadline:
                                _, running_page = call(other_chats[1])
                                if running_page['events'][-1]['type'] == 'turn_finished':
                                    break
                                time.sleep(.02)
                            self.assertEqual(running_page['events'][-1]['result_text'], REPLY)
                            self.assertFalse(running_page['events'][-1]['stopped'])
                            self.assertEqual(len(model.requests), 4)
                        finally:
                            gate.set()
                            reopened.terminate()
                            _, errors = reopened.communicate(timeout=15)
                            self.assertEqual(reopened.returncode, 0, errors)
                    with subprocess.Popen(
                        server_args, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                    ) as resumed_server:
                        try:
                            self.assertTrue(select.select([resumed_server.stdout], [], [], 15)[0])
                            origin = 'http://' + json.loads(resumed_server.stdout.readline())['address']
                            status, page = call(original_path)
                            self.assertEqual(status, 200, page)
                            self.assertEqual([(item['queued_id'], item['paused']) for item in page['queued_turns']],
                                             [(queued_a['queued_id'], True)])
                            self.assertEqual(len(model.requests), 4)
                            status, result = call(a + '/run-now', {})
                            self.assertEqual(status, 200, result)
                            self.assertEqual(result['queued_id'], queued_a['queued_id'])
                            deadline = time.monotonic() + 5
                            while time.monotonic() < deadline:
                                _, page = call(original_path)
                                last = page['events'][-1]
                                if last['type'] == 'turn_finished' and last['run_id'] == result['run_id']:
                                    break
                                time.sleep(.02)
                            self.assertEqual(last['result_text'], REPLY)
                            self.assertEqual(page['queued_turns'], [])
                            self.assertEqual(len(model.requests), 5)
                            self.assertIn('Edited paused message', json.dumps(model.requests[-1]))
                            code, read = call(original_path + '/read', {'last_read_agent_event_seq':last['seq']})
                            self.assertEqual(code, 200, read)
                            self.assertEqual(read['session']['last_read_agent_event_seq'], last['seq'])
                            self.assertEqual(call(original_path + '/read', {'last_read_agent_event_seq':last['seq'] + 100})[0], 409)
                            self.assertTrue(call(original_path + '/unread', {})[1]['session']['manual_unread'])

                            gate.clear()
                            status, waiting = call(original_path + '/turns', {
                                **body, 'client_request_id':'request_held_run', 'prompt':'Interrupt this held run',
                            })
                            self.assertEqual(status, 200, waiting)
                            deadline = time.monotonic() + 5
                            while len(model.requests) < 6 and time.monotonic() < deadline:
                                time.sleep(.02)
                            self.assertEqual(len(model.requests), 6)
                            status, next_queued = call(original_path + '/turns', {
                                **body, 'client_request_id':'request_force_next', 'prompt':'Run this queued message now',
                            })
                            self.assertEqual(status, 200, next_queued)
                            self.assertEqual(call(original_path + '/queue/stale/run-now', {})[0], 404)
                            code, promoted = call(original_path + '/queue/' + next_queued['queued_id'] + '/run-now', {})
                            self.assertEqual(code, 200, promoted)
                            self.assertTrue(promoted['interrupted'])
                            gate.set()
                            deadline = time.monotonic() + 5
                            while time.monotonic() < deadline:
                                _, page = call(original_path)
                                last = page['events'][-1]
                                if last['type'] == 'turn_finished' and last['run_id'] == promoted['run_id']:
                                    break
                                time.sleep(.02)
                            terminals = {event['run_id']:event for event in page['events']
                                         if event['type'] == 'turn_finished'}
                            self.assertTrue(terminals[waiting['run_id']]['stopped'])
                            self.assertEqual(terminals[promoted['run_id']]['result_text'], REPLY)
                            self.assertEqual(len(model.requests), 7)
                        finally:
                            gate.set()
                            resumed_server.terminate()
                            _, errors = resumed_server.communicate(timeout=15)
                            self.assertEqual(resumed_server.returncode, 0, errors)
                finally:
                    gate.set()
                    if server.poll() is None:
                        server.terminate()
                    _, stderr = server.communicate(timeout=15)
                    self.assertEqual(server.returncode, 0, stderr)
