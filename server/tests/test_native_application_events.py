"""Kill real native event owners and recover through actual HTTP startup."""
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import tempfile
import unittest
from urllib.request import Request, urlopen

SERVER = os.environ.get('AGENTSDOCK_NATIVE_SERVER_BINARY')
FIXTURE = os.environ.get('AGENTSDOCK_NATIVE_EVENT_FIXTURE')


@unittest.skipUnless(SERVER and FIXTURE, 'native server/event fixture binaries not built')
class NativeApplicationEventTests(unittest.TestCase):
    def test_conflicting_recovery_preserves_registry_journal_and_intent(self):
        for conflict in ('registry','journal','intent'):
            with self.subTest(conflict=conflict), tempfile.TemporaryDirectory(prefix='native-event-conflict-') as directory:
                state=Path(directory);state.chmod(0o700)
                (state/'.native-registry-fixture').touch(mode=0o600)
                worker=subprocess.Popen([FIXTURE,str(state),'create','prepared'],stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,env={'PATH':'/nonexistent'})
                try:
                    self.assertTrue(select.select([worker.stdout],[],[],15)[0])
                    self.assertEqual(json.loads(worker.stdout.readline()),{'phase':'prepared'})
                    worker.kill();worker.wait(timeout=10)
                finally:
                    if worker.poll() is None:worker.kill();worker.wait(timeout=10)
                    for pipe in (worker.stdin,worker.stdout,worker.stderr):pipe.close()
                registry=state/'sessions.json'
                journal=state/'sessions/fixture/events.jsonl'
                intent=state/'admin/session-event-transaction.json'
                if conflict=='registry':registry.write_text(json.dumps({'fixture':{'id':'fixture','title':'foreign'}}))
                if conflict=='journal':journal.write_text('foreign journal bytes\n')
                if conflict=='intent':intent.write_text('{malformed intent')
                before={path:path.read_bytes() if path.exists() else None for path in (registry,journal,intent)}
                process=subprocess.run([SERVER,'serve','--state-dir',str(state)],
                                       env={'PATH':'/nonexistent','AGENTSDOCK_AGENT_TOKEN':'event-test'},
                                       capture_output=True,text=True,timeout=15)
                self.assertNotEqual(process.returncode,0)
                self.assertNotIn('listening',process.stdout)
                for path,expected in before.items():
                    self.assertEqual(path.read_bytes() if path.exists() else None,expected)

    def test_killed_creation_and_backend_switch_recover_durable_decision(self):
        for operation in ('create', 'switch'):
            for phase in ('prepared', 'committed'):
                with self.subTest(operation=operation, phase=phase), tempfile.TemporaryDirectory(
                        prefix='native-event-recovery-') as directory:
                    state = Path(directory)
                    state.chmod(0o700)
                    (state / '.native-registry-fixture').touch(mode=0o600)
                    initial = {'id': 'fixture', 'backend': 'codex', 'title': 'New chat',
                               'sort_order': 1000, 'latest_event_seq': 1,
                               'latest_event_type': 'session_created'}
                    original_event = json.dumps({'seq': 1, 'session_id': 'fixture',
                                                 'type': 'session_created'}) + '\n'
                    if operation == 'switch':
                        (state / 'sessions.json').write_text(json.dumps({'fixture': initial}))
                        journal = state / 'sessions/fixture'
                        journal.mkdir(parents=True, mode=0o700)
                        journal.chmod(0o700)
                        (state / 'sessions').chmod(0o700)
                        (journal / 'events.jsonl').write_text(original_event)
                        (journal / 'events.jsonl').chmod(0o600)
                    worker = subprocess.Popen([FIXTURE, str(state), operation, phase],
                                              stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                              stderr=subprocess.PIPE, text=True, env={'PATH': '/nonexistent'})
                    try:
                        self.assertTrue(select.select([worker.stdout], [], [], 15)[0])
                        line = worker.stdout.readline()
                        self.assertTrue(line, worker.stderr.read() if worker.poll() is not None else 'fixture did not emit its phase')
                        self.assertEqual(json.loads(line), {'phase': phase})
                        worker.kill()
                        self.assertEqual(worker.wait(timeout=10), -signal.SIGKILL)
                    finally:
                        if worker.poll() is None:
                            worker.kill()
                            worker.wait(timeout=10)
                        for pipe in (worker.stdin, worker.stdout, worker.stderr):
                            pipe.close()
                    intent = state / 'admin/session-event-transaction.json'
                    self.assertTrue(intent.exists())
                    if operation == 'switch' and phase == 'committed':
                        expected_seq = 2
                    elif operation == 'create' and phase == 'prepared':
                        expected_seq = 0
                    else:
                        expected_seq = 1
                    server = subprocess.Popen([SERVER, 'serve', '--state-dir', str(state)],
                                              env={'PATH': '/nonexistent', 'AGENTSDOCK_AGENT_TOKEN': 'event-test'},
                                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                    try:
                        self.assertTrue(select.select([server.stdout], [], [], 15)[0])
                        line = server.stdout.readline()
                        self.assertTrue(line, 'native recovery failed to listen')
                        origin = 'http://' + json.loads(line)['address']
                        headers = {'Authorization': 'Bearer event-test'}
                        with urlopen(Request(origin + '/api/sessions', headers=headers), timeout=5) as response:
                            sessions = json.load(response)['sessions']
                        self.assertFalse(intent.exists())
                        if expected_seq == 0:
                            self.assertEqual(sessions, [])
                            self.assertFalse((state / 'sessions/fixture/events.jsonl').exists())
                        else:
                            with urlopen(Request(origin + '/api/sessions/fixture', headers=headers), timeout=5) as response:
                                detail = json.load(response)
                            self.assertEqual(detail['latest_seq'], expected_seq)
                            self.assertEqual(len(detail['events']), expected_seq)
                            self.assertEqual(detail['session']['backend'], 'claude' if expected_seq == 2 else 'codex')
                            if operation == 'switch' and phase == 'prepared':
                                self.assertEqual((state / 'sessions/fixture/events.jsonl').read_text(), original_event)
                    finally:
                        if server.poll() is None:
                            server.send_signal(signal.SIGTERM)
                        self.assertEqual(server.wait(timeout=10), 0)
                        server.stdout.close()
                        server.stderr.close()
