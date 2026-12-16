"""Isolated native HTTP contract for Codex goals admin routes."""
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen


SERVER = os.environ.get('AGENTSDOCK_NATIVE_SERVER_BINARY')


@unittest.skipUnless(SERVER, 'native server binary not built')
class NativeCodexGoalsAdminTests(unittest.TestCase):
    def test_read_write_contract_and_native_admin_auth(self):
        previous = os.umask(0o077)
        self.addCleanup(os.umask, previous)
        with tempfile.TemporaryDirectory(prefix='native-goals-admin-') as directory:
            state = Path(directory) / 'state'
            state.mkdir(mode=0o700)
            process = subprocess.Popen([
                SERVER, 'serve', '--state-dir', str(state),
            ], env={**os.environ, 'AGENTSDOCK_AGENT_TOKEN': 'isolated-test-token'},
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            try:
                line = process.stdout.readline()
                self.assertTrue(line, 'native server exited before listening')
                url = ('http://' + json.loads(line)['address'] +
                       '/api/admin/codex/goals')
                for target, headers, status in (
                    (url, {}, 401),
                    (url + '?token=isolated-test-token', {}, 401),
                    (url, {'Origin': 'https://example.invalid',
                           'X-AgentsDock-Token': 'isolated-test-token'}, 403),
                ):
                    with self.subTest(status=status), self.assertRaises(HTTPError) as denied:
                        urlopen(Request(target, headers=headers), timeout=5)
                    self.assertEqual(denied.exception.code, status)
                with self.assertRaises(HTTPError) as head:
                    urlopen(Request(url, method='HEAD', headers={
                        'X-AgentsDock-Token': 'isolated-test-token',
                    }), timeout=5)
                self.assertEqual(head.exception.code, 405)
                with urlopen(Request(url, headers={
                    'X-AgentsDock-Token': 'isolated-test-token',
                }), timeout=5) as response:
                    self.assertEqual(response.status, 200)
                    expected = {
                        'enabled': True,
                        'configurable': False,
                        'default_enabled': True,
                        'scope': 'server',
                        'reconfiguring': False,
                        'message': ('Persistent Codex goals are always available. '
                                    'Manage each goal in its chat.'),
                    }
                    self.assertEqual(json.load(response), expected)
                headers = {'X-AgentsDock-Token': 'isolated-test-token',
                           'Content-Type': 'application/json'}
                for denied_headers, denied_status in (
                    ({'Content-Type': 'application/json'}, 401),
                    ({**headers, 'Origin': 'https://example.invalid'}, 403),
                ):
                    with self.assertRaises(HTTPError) as denied:
                        urlopen(Request(url, method='PUT', headers=denied_headers,
                                        data=b'{'), timeout=5)
                    self.assertEqual(denied.exception.code, denied_status)
                for body, status, detail in (
                    ({'enabled': True}, 200, expected),
                    ({'enabled': 'yes'}, 200, expected),
                    ({'enabled': 1}, 200, expected),
                    ({'enabled': False}, 409, {'detail':
                        'Persistent Codex goals cannot be disabled server-wide. '
                        'Pause individual goals in their chats.'}),
                    ({}, 422, {'detail': [{'type': 'missing',
                        'loc': ['body', 'enabled'], 'msg': 'Field required', 'input': {}}]}),
                    ({'enabled': None}, 422, {'detail': [{'type': 'bool_type',
                        'loc': ['body', 'enabled'], 'msg': 'Input should be a valid boolean',
                        'input': None}]}),
                    ({'enabled': 'bad'}, 422, {'detail': [{'type': 'bool_parsing',
                        'loc': ['body', 'enabled'], 'msg':
                        'Input should be a valid boolean, unable to interpret input',
                        'input': 'bad'}]}),
                ):
                    with self.subTest(body=body):
                        request = Request(url, method='PUT', headers=headers,
                                          data=json.dumps(body).encode())
                        if status == 200:
                            with urlopen(request, timeout=5) as response:
                                self.assertEqual(response.status, status)
                                self.assertEqual(json.load(response), detail)
                        else:
                            with self.assertRaises(HTTPError) as rejected:
                                urlopen(request, timeout=5)
                            self.assertEqual(rejected.exception.code, status)
                            self.assertEqual(json.load(rejected.exception), detail)
                with urlopen(Request(url, headers={
                    'X-AgentsDock-Token': 'isolated-test-token',
                }), timeout=5) as response:
                    self.assertEqual(json.load(response), expected)
                for raw, status, expected_error in (
                    (b'', 400, {'detail': 'Codex settings request content length is invalid'}),
                    (b' ' * 257, 413, {'detail': 'request body is too large'}),
                    (b'{', 422, {'detail': [{'type': 'json_invalid',
                        'loc': ['body', 1], 'msg': 'JSON decode error', 'input': {},
                        'ctx': {'error': 'Expecting property name enclosed in double quotes'}}]}),
                    (b'{"enabled":', 422, {'detail': [{'type': 'json_invalid',
                        'loc': ['body', 11], 'msg': 'JSON decode error', 'input': {},
                        'ctx': {'error': 'Expecting value'}}]}),
                ):
                    with self.subTest(raw=raw):
                        with self.assertRaises(HTTPError) as rejected:
                            urlopen(Request(url, method='PUT', headers=headers, data=raw), timeout=5)
                        self.assertEqual(rejected.exception.code, status)
                        self.assertEqual(json.load(rejected.exception), expected_error)
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGTERM)
                self.assertEqual(process.wait(timeout=10), 0)
                process.stdout.close()
                process.stderr.close()
