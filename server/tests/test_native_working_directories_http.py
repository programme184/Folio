"""Compare Rust HTTP directory completion with the maintained host."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

SERVER = os.environ.get('AGENTSDOCK_NATIVE_SERVER_BINARY')


@unittest.skipUnless(SERVER, 'native server binary not built')
class NativeWorkingDirectoriesTests(unittest.TestCase):
    def test_completion(self):
        with tempfile.TemporaryDirectory(prefix='native-directory-completion-') as directory:
            root = Path(directory)
            state = root / 'state'
            workspace = root / 'workspace'
            state.mkdir(mode=0o700)
            workspace.mkdir()
            for name in ('Alpha', 'alpha-2', 'Straße', 'Zebra', '.hidden'):
                (workspace / name).mkdir()
            (workspace / 'Alias').symlink_to('Alpha', target_is_directory=True)
            (workspace / 'broken').symlink_to('absent', target_is_directory=True)
            (workspace / 'artifact.txt').write_text('not a directory')
            cases = [
                ('', 24), ('a', 2), ('STRASS', 24), ('.h', 24), ('~/a', 24),
                (str(workspace / 'Alpha' / '..'), 24),
                (str(workspace / 'absent' / 'x'), 24),
                (str(workspace / 'artifact.txt' / 'x'), 24),
                (str(workspace / 'Alias'), 24),
            ]
            env = {
                **os.environ, 'HOME': str(workspace), 'AGENTSDOCK_AGENT_CWD': str(workspace),
                'AGENTSDOCK_WORKSPACE_PATH_MAX_CHARS': '4096',
                'AGENTSDOCK_STATE_DIR': str(state), 'AGENTSDOCK_AGENT_TOKEN': 'directory-test',
            }
            oracle = subprocess.run([
                sys.executable, '-c', 'import agent_server,json,sys; '
                'print(json.dumps([agent_server.complete_working_directory_sync(path,limit) '
                'for path,limit in json.load(sys.stdin)]))',
            ], cwd=Path(__file__).resolve().parents[1], env=env, text=True,
                input=json.dumps(cases), capture_output=True, check=True)
            with subprocess.Popen(
                [SERVER, 'serve', '--state-dir', str(state)], env=env,
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            ) as process:
                try:
                    line = process.stdout.readline()
                    self.assertTrue(line, 'server did not listen')
                    url = 'http://' + json.loads(line)['address'] + '/api/working-directories/complete'
                    headers = {'X-AgentsDock-Token': 'directory-test'}
                    with self.assertRaises(HTTPError) as unauthorized:
                        urlopen(url, timeout=5)
                    self.assertEqual(unauthorized.exception.code, 401)
                    unauthorized.exception.close()
                    for (path, limit), expected in zip(cases, json.loads(oracle.stdout), strict=True):
                        with self.subTest(path=path, limit=limit):
                            query = urlencode({'path': path, 'limit': limit})
                            with urlopen(Request(url + '?' + query, headers=headers), timeout=5) as response:
                                self.assertEqual(json.load(response), expected)
                    for query, status in [('path=%00', 400), ('limit=51', 422), ('remote_host=peer', 503)]:
                        with self.assertRaises(HTTPError) as rejected:
                            urlopen(Request(url + '?' + query, headers=headers), timeout=5)
                        self.assertEqual(rejected.exception.code, status)
                        rejected.exception.close()
                finally:
                    if process.poll() is None:
                        process.send_signal(signal.SIGTERM)
                    self.assertEqual(process.wait(timeout=10), 0)
