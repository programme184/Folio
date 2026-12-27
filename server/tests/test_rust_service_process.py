"""Independent Rust process acceptance; explicitly not full desktop API parity.

Set AGENTSDOCK_NATIVE_SERVER_BIN to the locally built agentsd executable.
No installed services, provider credentials or existing state are used.
"""
import http.client
import json
import os
from pathlib import Path
import select
import signal
import socket
import subprocess
import sys
import tempfile
import unittest

BINARY = os.environ.get('AGENTSDOCK_NATIVE_SERVER_BIN')


@unittest.skipUnless(BINARY and Path(BINARY).is_file(), 'independent Rust server not built')
class NativeServiceProcessTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='native-server-process-')
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.state = self.root / 'state'
        self.env = {'PATH': '/nonexistent', 'HOME': str(self.root),
                    'AGENTSDOCK_AGENT_TOKEN': 'disposable-native-secret'}
        self.processes = []
        self.addCleanup(self.stop_all)

    def stop_all(self):
        for process in reversed(self.processes):
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)
            for stream in (process.stdout, process.stderr):
                if stream:
                    stream.close()

    def command(self):
        return [BINARY, 'serve', '--state-dir', str(self.state), '--port', '0']

    def start(self):
        process = subprocess.Popen(self.command(), env=self.env,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   text=True)
        self.processes.append(process)
        self.assertTrue(select.select([process.stdout], [], [], 10)[0], 'startup timed out')
        line = process.stdout.readline()
        if not line:
            self.fail(process.stderr.read())
        metadata = json.loads(line)
        self.assertFalse(metadata['client_api_ready'])
        self.assertNotIn('disposable-native-secret', line)
        address, port = metadata['address'].rsplit(':', 1)
        self.assertEqual(address, '127.0.0.1')
        return process, int(port)

    def request(self, port, headers=None, path='/internal/native/v1/status'):
        connection = http.client.HTTPConnection('127.0.0.1', port, timeout=3)
        try:
            connection.putrequest('GET', path)
            for name, value in headers or []:
                connection.putheader(name, value)
            connection.endheaders()
            response = connection.getresponse()
            return response.status, response.read()
        finally:
            connection.close()

    def legacy_contender(self, module):
        # Legacy acquisition uses the maintained implementation in a separate
        # interpreter. The Rust daemon itself cannot find or spawn Python.
        source = str(Path(__file__).resolve().parents[1])
        action = ('server_instances.acquire_state_lock(Path(sys.argv[1]))' if module == 'server_instances'
                  else 'execution_ownership.acquire_state_ownership(Path(sys.argv[1]))')
        return subprocess.run([sys.executable, '-c',
                               f'import {module},sys;from pathlib import Path;{action}', str(self.state)],
                              env={**os.environ, 'PYTHONPATH': source, 'AGENTSDOCK_RUST_LIFECYCLE': '0'},
                              capture_output=True, text=True, timeout=10)

    def test_real_transport_authentication_and_no_false_client_readiness(self):
        process, port = self.start()
        token = ('X-AgentsDock-Token', 'disposable-native-secret')
        self.assertEqual(self.request(port)[0], 401)
        self.assertEqual(self.request(port, [('Authorization', 'Bearer disposable-native-secret')])[0], 401)
        for name in ('Origin', 'Cookie', 'Sec-Fetch-Mode'):
            self.assertEqual(self.request(port, [token, (name, '')])[0], 403)
        for query in ('token=x', '%74oken=x', 'other=y&token='):
            self.assertEqual(self.request(port, [token], '/internal/native/v1/status?' + query)[0], 401)
        for duplicate in (token, ('X-ZenithDock-Token', token[1])):
            self.assertEqual(self.request(port, [token, duplicate])[0], 401)
        status, body = self.request(port, [token])
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body), {'runtime': 'rust', 'client_api_ready': False, 'state_owned': True})
        status, body = self.request(port, [token], '/api/health')
        self.assertEqual(status, 503)
        health = json.loads(body)
        self.assertIs(health['ok'], False)
        self.assertIs(health['client_api_ready'], False)
        self.assertIs(health['chat_readiness']['ready'], False)
        process.send_signal(signal.SIGTERM)
        self.assertEqual(process.wait(timeout=15), 0)

    def test_registry_loads_legacy_snapshot_without_rewriting_or_leaking_records(self):
        self.state.mkdir(mode=0o700)
        source = self.state / 'sessions.json'
        raw = json.dumps({'fixture': {'id': 'fixture', 'backend': 'codex',
                         'system_prompt': 'synthetic private prompt',
                         'latest_agent_event_seq': 2**130,
                         'unknown_future': {'$serde_json::private::Number': '123'}}}).encode()
        source.write_bytes(raw)
        token = [('X-AgentsDock-Token', 'disposable-native-secret')]
        for _ in range(2):
            process, port = self.start()
            endpoint = '/internal/native/v1/session-registry'
            self.assertEqual(self.request(port, path=endpoint)[0], 401)
            status, body = self.request(port, token, endpoint)
            self.assertEqual(status, 200)
            self.assertEqual(json.loads(body), {'runtime': 'rust', 'client_api_ready': False,
                'record_count': 1, 'revision': 0, 'persisted_revision': 0,
                'durable_revision': 0, 'writes': 0, 'last_write_failed': False, 'transaction_recovery_required': False,'pending_cleanup':0})
            self.assertNotIn(b'synthetic private prompt', body)
            self.assertNotIn(b'unknown_future', body)
            process.terminate()
            self.assertEqual(process.wait(timeout=15), 0)
            self.assertEqual(source.read_bytes(), raw)

    def test_unreadable_registry_refuses_startup_and_preserves_bytes(self):
        self.state.mkdir(mode=0o700)
        source = self.state / 'sessions.json'
        for raw in (b'{truncated', b'[]', b'{"fixture": false}'):
            source.write_bytes(raw)
            failed = subprocess.run(self.command(), env=self.env, capture_output=True, text=True, timeout=10)
            self.assertNotEqual(failed.returncode, 0)
            self.assertEqual(failed.stdout, '')
            self.assertEqual(source.read_bytes(), raw)
        source.unlink()
        source.symlink_to(self.state / 'missing-snapshot')
        failed = subprocess.run(self.command(), env=self.env, capture_output=True, text=True, timeout=10)
        self.assertNotEqual(failed.returncode, 0)
        self.assertTrue(source.is_symlink())

    def test_both_legacy_entry_points_are_fenced_and_reusable_after_exit(self):
        process, port = self.start()
        for module in ('server_instances', 'execution_ownership'):
            result = self.legacy_contender(module)
            self.assertNotEqual(result.returncode, 0)
            self.assertTrue('Another' in result.stderr, result.stderr)
        failed = subprocess.run(self.command(), env=self.env, capture_output=True, text=True, timeout=10)
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn('Another process owns', failed.stderr)
        self.assertEqual(self.request(port, [('X-AgentsDock-Token', 'disposable-native-secret')])[0], 200)
        inode = (self.state / 'admin/state-owner.lock').stat().st_ino
        process.terminate()
        self.assertEqual(process.wait(timeout=15), 0)
        for module in ('server_instances', 'execution_ownership'):
            result = self.legacy_contender(module)
            self.assertEqual(result.returncode, 0, result.stderr)
        restarted, new_port = self.start()
        self.assertEqual((self.state / 'admin/state-owner.lock').stat().st_ino, inode)
        self.assertEqual(self.request(new_port, [('X-AgentsDock-Token', 'disposable-native-secret')])[0], 200)
        restarted.terminate()
        self.assertEqual(restarted.wait(timeout=15), 0)

    def test_legacy_execution_owner_blocks_native_without_retaining_process_lease(self):
        self.state.mkdir(mode=0o700)
        from execution_ownership import acquire_state_ownership, _release_state_ownership_for_tests
        owner = acquire_state_ownership(self.state)
        try:
            failed = subprocess.run(self.command(), env=self.env, capture_output=True, text=True, timeout=10)
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn('Another process owns', failed.stderr)
            # Failed dual acquisition released the first fence.
            self.assertEqual(self.legacy_contender('server_instances').returncode, 0)
        finally:
            _release_state_ownership_for_tests(owner)
        self.start()

    def test_bind_failure_and_abrupt_exit_release_both_fences(self):
        with socket.socket() as occupied:
            occupied.bind(('127.0.0.1', 0))
            occupied.listen()
            command = self.command()
            command[-1] = str(occupied.getsockname()[1])
            failed = subprocess.run(command, env=self.env, capture_output=True, text=True, timeout=10)
            self.assertNotEqual(failed.returncode, 0)
            self.assertEqual(failed.stdout, '')
        for module in ('server_instances', 'execution_ownership'):
            result = self.legacy_contender(module)
            self.assertEqual(result.returncode, 0, result.stderr)
        process, _ = self.start()
        process.kill()
        process.wait(timeout=5)
        for module in ('server_instances', 'execution_ownership'):
            result = self.legacy_contender(module)
            self.assertEqual(result.returncode, 0, result.stderr)
        self.start()

    def test_changed_lock_fails_closed_and_missing_secret_never_creates_state(self):
        env = {**self.env, 'AGENTSDOCK_AGENT_TOKEN': ''}
        failed = subprocess.run(self.command(), env=env, capture_output=True, text=True, timeout=10)
        self.assertNotEqual(failed.returncode, 0)
        self.assertFalse(self.state.exists())
        process, port = self.start()
        lock = self.state / 'admin/state-owner.lock'
        lock.rename(lock.with_name('old-owner.lock'))
        lock.touch(mode=0o600)
        status, _ = self.request(port, [('X-AgentsDock-Token', 'disposable-native-secret')])
        self.assertEqual(status, 503)
        self.assertIsNone(process.poll())


if __name__ == '__main__':
    unittest.main()
