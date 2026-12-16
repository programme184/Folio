"""Real native HTTP/WebSocket catch-up, live delivery and client auth protocol."""
import base64
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import tempfile
import unittest
from urllib.request import Request, urlopen

from websockets.exceptions import ConnectionClosed
from websockets.sync.client import connect

SERVER = os.environ.get('AGENTSDOCK_NATIVE_SERVER_BINARY')


@unittest.skipUnless(SERVER, 'native server binary not built')
class NativeSessionEventsTests(unittest.TestCase):
    def test_auth_catchup_live_reconnect_privacy_heartbeat_and_shutdown(self):
        with tempfile.TemporaryDirectory(prefix='native-events-http-') as directory:
            state = Path(directory) / 'state'
            state.mkdir(mode=0o700)
            process = None

            def start():
                nonlocal process, origin, websocket
                process = subprocess.Popen([SERVER, 'serve', '--state-dir', str(state)],
                                          env={**os.environ, 'AGENTSDOCK_AGENT_TOKEN': 'events-test',
                                               'AGENTSDOCK_BACKEND': 'codex'},
                                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                self.assertTrue(select.select([process.stdout], [], [], 15)[0])
                line = process.stdout.readline()
                self.assertTrue(line, 'server did not listen')
                origin = 'http://' + json.loads(line)['address']
                websocket = origin.replace('http://', 'ws://')

            def stop():
                if process and process.poll() is None:
                    process.send_signal(signal.SIGTERM)
                    self.assertEqual(process.wait(timeout=10), 0)
                if process:
                    process.stdout.close()
                    process.stderr.close()

            def call(path, body, method='POST'):
                request = Request(origin + path, method=method, data=json.dumps(body).encode(),
                                  headers={'Authorization': 'Bearer events-test', 'Content-Type': 'application/json'})
                with urlopen(request, timeout=10) as response:
                    return json.load(response)

            origin = websocket = ''
            try:
                start()
                session = call('/api/sessions', {'cwd': directory})['session']
                path = '/api/sessions/' + session['id']
                endpoint = websocket + path + '/events'
                for url, code in ((endpoint, 4401),
                                  (websocket + '/api/sessions/missing/events?token=events-test', 4404)):
                    with connect(url) as denied, self.assertRaises(ConnectionClosed) as closed:
                        denied.recv(timeout=5)
                    self.assertEqual(closed.exception.rcvd.code, code)
                # Authentication is exactly the desktop's endpoint/token offer.
                token = base64.urlsafe_b64encode(b'events-test').decode().rstrip('=')
                with connect(endpoint + '?liveness=true', subprotocols=[
                    'agentsdock-events-v1', 'agentsdock-token.' + token,
                ]) as stream:
                    self.assertEqual(stream.subprotocol, 'agentsdock-events-v1')
                    first = json.loads(stream.recv(timeout=5))
                    self.assertEqual((first['seq'], first['type']), (1, 'session_created'))
                    ready = json.loads(stream.recv(timeout=5))
                    self.assertEqual((ready['type'], ready['phase']), ('event_stream_status', 'ready'))
                    self.assertNotIn('seq', ready)
                    # Another chat must never appear on this stream.
                    call('/api/sessions', {'cwd': directory, 'title': 'Other'})
                    for seq, backend in ((2, 'claude'), (3, 'codex')):
                        updated = call(path, {'backend': backend}, method='PATCH')['session']
                        event = json.loads(stream.recv(timeout=5))
                        self.assertEqual((event['session_id'], event['seq'], event['new']),
                                         (session['id'], seq, backend))
                        self.assertEqual(updated['latest_event_seq'], seq)
                    with connect(endpoint + '?token=events-test&after=2&liveness=true') as resumed:
                        event = json.loads(resumed.recv(timeout=5))
                        self.assertEqual(event['seq'], 3)
                        self.assertEqual(json.loads(resumed.recv(timeout=5))['phase'], 'ready')
                    snapshot = state / 'sessions.json'
                    before = (snapshot.read_bytes(), snapshot.stat().st_mtime_ns)
                    heartbeat = json.loads(stream.recv(timeout=20))
                    self.assertEqual((heartbeat['type'], heartbeat['phase']), ('event_stream_status', 'heartbeat'))
                    self.assertNotIn('seq', heartbeat)
                    self.assertEqual(before, (snapshot.read_bytes(), snapshot.stat().st_mtime_ns))
                    process.send_signal(signal.SIGTERM)
                    with self.assertRaises(ConnectionClosed) as closed:
                        stream.recv(timeout=5)
                    self.assertEqual(closed.exception.rcvd.code, 1012)
                    self.assertEqual(process.wait(timeout=10), 0)
                stop()
                # Preserve valid provenance while injecting private fields into
                # a disposable source file; read egress must still whitelist.
                journal = state / 'sessions' / session['id'] / 'events.jsonl'
                rows = [json.loads(line) for line in journal.read_text().splitlines()]
                rows[0]['_private_authority'] = 'must-not-leak'
                rows[0]['session']['_private_authority'] = 'must-not-leak'
                journal.write_text(''.join(json.dumps(row) + '\n' for row in rows))
                start()
                with connect(websocket + path + '/events', additional_headers={
                    'X-AgentsDock-Token': 'events-test',
                }) as replay:
                    events = [replay.recv(timeout=5) for _ in range(3)]
                    self.assertEqual([json.loads(raw)['seq'] for raw in events], [1, 2, 3])
                    self.assertNotIn('must-not-leak', ''.join(events))
            finally:
                stop()
