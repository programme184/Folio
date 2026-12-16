"""Native HTTP -> manager -> real stdio fixture; isolated state only."""
import json
import os
from pathlib import Path
import signal
import shlex
import socket
import subprocess
import tempfile
import time
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen


SERVER = os.environ.get('AGENTSDOCK_NATIVE_SERVER_BINARY')
FIXTURE = os.environ.get('AGENTSDOCK_NATIVE_CODEX_FIXTURE')


@unittest.skipUnless(SERVER and FIXTURE, 'native server and Codex peer not built')
class NativeCodexApiTests(unittest.TestCase):
    def test_disconnected_http_waiter_does_not_cancel_admitted_sdk_rpc(self):
        previous = os.umask(0o077)
        self.addCleanup(os.umask, previous)
        with tempfile.TemporaryDirectory(prefix='native-codex-disconnect-') as directory:
            root = Path(directory)
            state = root / 'state'
            state.mkdir(mode=0o700)
            home = root / 'home' / '.codex'
            home.mkdir(parents=True, mode=0o700)
            (state / 'sessions.json').write_text(json.dumps({
                'chat': {'id': 'chat', 'backend': 'codex'},
            }))
            gate, entered, completed = (root / name for name in ('gate', 'entered', 'completed'))
            os.mkfifo(gate, 0o600)
            wrapper = root / 'codex-peer'
            settings = {
                'AGENTSDOCK_CODEX_RPC_FIXTURE': '1',
                'AGENTSDOCK_CODEX_RPC_CONFIG_GATE': str(gate),
                'AGENTSDOCK_CODEX_RPC_CONFIG_ENTERED': str(entered),
                'AGENTSDOCK_CODEX_RPC_CONFIG_COMPLETED': str(completed),
            }
            assignments = ' '.join(key + '=' + shlex.quote(value)
                                   for key, value in settings.items())
            wrapper.write_text('#!/bin/sh\n' + assignments + ' exec ' +
                               shlex.quote(str(Path(FIXTURE).resolve())) + ' "$@"\n')
            wrapper.chmod(0o700)
            process = subprocess.Popen([
                SERVER, 'serve', '--state-dir', str(state), '--codex-bin',
                str(wrapper), '--codex-home', str(home),
            ], env={**os.environ, 'AGENTSDOCK_AGENT_TOKEN': 'isolated-test-token'},
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            try:
                line = process.stdout.readline()
                self.assertTrue(line, 'native server exited before listening')
                address = json.loads(line)['address']
                host, port = address.rsplit(':', 1)
                with socket.create_connection((host, int(port)), timeout=5) as connection:
                    connection.sendall(
                        b'POST /internal/native/v1/codex/sessions/chat/lease-check HTTP/1.1\r\n'
                        b'Host: localhost\r\nX-AgentsDock-Token: isolated-test-token\r\n'
                        b'Content-Length: 0\r\nConnection: close\r\n\r\n')
                    for _ in range(300):
                        if entered.exists():
                            break
                        time.sleep(.01)
                    else:
                        self.fail('SDK did not receive HTTP-triggered config request')
                process.send_signal(signal.SIGTERM)
                time.sleep(.05)
                self.assertIsNone(process.poll(), 'shutdown abandoned admitted SDK work')
                with gate.open('wb', buffering=0) as stream:
                    stream.write(b'1')
                for _ in range(300):
                    if completed.exists():
                        break
                    time.sleep(.01)
                else:
                    self.fail('SDK request stopped after HTTP connection closed')
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGTERM)
                self.assertEqual(process.wait(timeout=10), 0)
                process.stdout.close()
                process.stderr.close()

    def test_authenticated_lease_reuses_owned_sdk_and_shutdown_joins(self):
        previous = os.umask(0o077)
        self.addCleanup(os.umask, previous)
        with tempfile.TemporaryDirectory(prefix='native-codex-api-') as directory:
            root = Path(directory)
            state = root / 'state'
            state.mkdir(mode=0o700)
            home = root / 'home' / '.codex'
            home.mkdir(parents=True, mode=0o700)
            (state / 'sessions.json').write_text(json.dumps({
                'chat': {'id': 'chat', 'backend': 'codex'},
            }))
            wrapper = root / 'codex-peer'
            wrapper.write_text('#!/bin/sh\nAGENTSDOCK_CODEX_RPC_FIXTURE=1 exec ' +
                               shlex.quote(str(Path(FIXTURE).resolve())) + ' "$@"\n')
            wrapper.chmod(0o700)
            process = subprocess.Popen([
                SERVER, 'serve', '--state-dir', str(state), '--codex-bin',
                str(wrapper), '--codex-home', str(home),
            ], env={**os.environ, 'AGENTSDOCK_AGENT_TOKEN': 'isolated-test-token'},
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            try:
                line = process.stdout.readline()
                self.assertTrue(line, 'native server exited before listening')
                address = json.loads(line)['address']
                url = 'http://' + address + '/internal/native/v1/codex/sessions/chat/lease-check'
                with self.assertRaises(HTTPError) as denied:
                    urlopen(Request(url, method='POST'), timeout=5)
                self.assertEqual(denied.exception.code, 401)
                generations = []
                for _ in range(2):
                    request = Request(url, method='POST', headers={
                        'X-AgentsDock-Token': 'isolated-test-token',
                    })
                    with urlopen(request, timeout=10) as response:
                        self.assertEqual(response.status, 200)
                        receipt = json.load(response)
                        self.assertEqual(set(receipt), {'generation', 'session_id'})
                        self.assertEqual(receipt['session_id'], 'chat')
                        generations.append(receipt['generation'])
                self.assertEqual(generations, [1, 1])
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGTERM)
                self.assertEqual(process.wait(timeout=10), 0)
                process.stdout.close()
                process.stderr.close()
