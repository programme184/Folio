"""Native admin transport and owned settings; endpoint credentials are synthetic.

Real HTTP and private files are exercised. The loopback endpoint is not live
provider or desktop settings acceptance.
"""
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import tempfile
import threading
import time
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen

import codex_provider
from websockets.sync.client import connect

SERVER = os.environ.get('AGENTSDOCK_NATIVE_SERVER_BINARY')
CODEX = os.environ.get('AGENTSDOCK_NATIVE_CODEX_BINARY')


@unittest.skipUnless(SERVER, 'native server binary not built')
class NativeCodexProviderHttpTests(unittest.TestCase):
    @unittest.skipUnless(CODEX, 'actual isolated Codex CLI probe not requested')
    def test_actual_native_cli_probe_over_http_and_owned_workspace_cleanup(self):
        from server.tests.native_responses_fixture import ResponsesFixture, KEY
        from server.tests.native_probe_responses_fixture import ProbeScenario
        with tempfile.TemporaryDirectory(prefix='native-provider-cli-http-') as directory:
            root=Path(directory)
            state=root/'state';state.mkdir(mode=0o700)
            home=root/'home';home.mkdir(mode=0o700)
            codex_home=home/'.codex';codex_home.mkdir(mode=0o700)
            auth=codex_home/'auth.json'
            auth.write_text(json.dumps({'auth_mode':'apikey','OPENAI_API_KEY':'unrelated-normal-synthetic-key'}))
            auth.chmod(0o600)
            original=auth.read_bytes()
            process=subprocess.Popen([SERVER,'serve','--state-dir',str(state),'--codex-bin',str(Path(CODEX).absolute()),
                                      '--codex-home',str(codex_home)],
                                     env={**os.environ,'AGENTSDOCK_AGENT_TOKEN':'provider-cli-test'},
                                     stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
            try:
                self.assertTrue(select.select([process.stdout],[],[],15)[0])
                origin='http://'+json.loads(process.stdout.readline())['address']
                for mode in ('normal','error:401'):
                    with self.subTest(mode=mode), ResponsesFixture(responder=ProbeScenario(summary='supported',mode=mode)) as endpoint:
                        request=Request(origin+'/api/admin/codex/provider/test',method='POST',
                                        data=json.dumps({'base_url':endpoint.url,'api_key':KEY,'model':'gpt-5.5'}).encode(),
                                        headers={'X-AgentsDock-Token':'provider-cli-test','Content-Type':'application/json'})
                        with urlopen(request,timeout=55) as response:
                            raw=response.read().decode()
                        self.assertNotIn(KEY,raw)
                        report=json.loads(raw)
                        if mode=='normal':
                            self.assertTrue(report['ok'],report)
                            self.assertTrue(all(report['checks'].values()))
                            self.assertEqual(report['compatibility'],'verified')
                        else:
                            self.assertFalse(report['ok'])
                            self.assertEqual(len(endpoint.requests),1,'native probe must not replay failed model work')
                        for upstream in endpoint.requests:
                            self.assertNotIn('unrelated-normal-synthetic-key',json.dumps(upstream))
                    self.assertEqual(auth.read_bytes(),original)
                    self.assertEqual(list((state/'admin/connection-probes').iterdir()),[])
            finally:
                if process.poll() is None:process.send_signal(signal.SIGTERM)
                self.assertEqual(process.wait(timeout=15),0)
                process.stdout.close();process.stderr.close()

    def test_native_auth_check_save_catalog_waiter_loss_forget_and_restart(self):
        gate = threading.Event()
        gate.set()
        entered = threading.Event()
        counts = {'b': 0}

        class Endpoint(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                auth = self.headers.get('Authorization', '')
                if self.path != '/v1/models':
                    self.send_error(404)
                    return
                if auth not in ('Bearer synthetic-a', 'Bearer synthetic-b'):
                    self.send_response(401)
                    self.send_header('Content-Length', '0')
                    self.end_headers()
                    return
                if auth == 'Bearer synthetic-b':
                    counts['b'] += 1
                    entered.set()
                    if not gate.wait(timeout=10):
                        self.send_error(503)
                        return
                payload = json.dumps({'data': [{'id': 'gpt-5.2', 'name': 'Synthetic Model',
                                               'supported_parameters': ['tools', 'reasoning'],
                                               'reasoning_efforts': ['low', 'high']}]}).encode()
                self.send_response(200)
                self.send_header('Content-Type', 'application/json')
                self.send_header('Content-Length', str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        endpoint = ThreadingHTTPServer(('127.0.0.1', 0), Endpoint)
        thread = threading.Thread(target=endpoint.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(endpoint.server_close)
        self.addCleanup(endpoint.shutdown)
        self.addCleanup(gate.set)
        with tempfile.TemporaryDirectory(prefix='native-provider-http-') as directory:
            state = Path(directory) / 'state'
            state.mkdir(mode=0o700)
            process = None
            origin = ''
            path = '/api/admin/codex/provider'
            selected = {'base_url': f'http://127.0.0.1:{endpoint.server_port}/v1', 'api_key': 'synthetic-a'}

            def start():
                nonlocal process, origin
                process = subprocess.Popen([SERVER, 'serve', '--state-dir', str(state)],
                                          env={**os.environ, 'AGENTSDOCK_AGENT_TOKEN': 'provider-test'},
                                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                self.assertTrue(select.select([process.stdout], [], [], 15)[0])
                line = process.stdout.readline()
                self.assertTrue(line, 'native server did not listen')
                origin = 'http://' + json.loads(line)['address']

            def stop():
                if process and process.poll() is None:
                    process.send_signal(signal.SIGTERM)
                    self.assertEqual(process.wait(timeout=15), 0)
                if process:
                    process.stdout.close()
                    process.stderr.close()

            def call(suffix='', body=None, method=None, headers=None):
                headers = {'X-AgentsDock-Token': 'provider-test', 'Content-Type': 'application/json', **(headers or {})}
                target = suffix if suffix.startswith('/api/') else path + suffix
                request = Request(origin + target, headers=headers, method=method,
                                  data=None if body is None else json.dumps(body).encode())
                with urlopen(request, timeout=15) as response:
                    if target.startswith('/api/admin/'):
                        self.assertEqual(response.headers['Cache-Control'], 'no-store')
                    raw = response.read().decode()
                    self.assertNotIn('synthetic-a', raw)
                    self.assertNotIn('synthetic-b', raw)
                    return json.loads(raw)

            def expected():
                status = codex_provider.ProviderStore(state / 'admin/codex-provider').status(available=False)
                return {**status, 'connection_check_available': True}

            try:
                start()
                self.assertEqual(call(), expected())
                for headers, status in (({'Authorization': 'Bearer provider-test', 'X-AgentsDock-Token': ''}, 401),
                                        ({'Origin': 'https://example.invalid'}, 403),
                                        ({'Cookie': 'ambient=1'}, 403)):
                    with self.assertRaises(HTTPError) as denied:
                        call(headers=headers)
                    self.assertEqual(denied.exception.code, status)
                    denied.exception.close()
                for body, status in (({**selected, 'connection_verified': True}, 400),
                                     ({**selected, 'verify_connection': 'true'}, 422),
                                     ({**selected, 'api_key': 'bad key'}, 400)):
                    with self.assertRaises(HTTPError) as rejected:
                        call(body=body, method='PUT')
                    self.assertEqual(rejected.exception.code, status)
                    rejected.exception.close()
                    self.assertFalse(call()['configured'])
                saved = call(body={**selected, 'verify_connection': True}, method='PUT')
                self.assertTrue(saved['configured'])
                self.assertTrue(saved['connection_verified'])
                self.assertEqual(saved, expected())
                revision = saved['credential_id']
                metadata = state / 'admin/codex-provider/settings.json'
                self.assertNotIn('synthetic-a', metadata.read_text())
                credential = metadata.parent / ('credential-' + revision + '.json')
                self.assertEqual(credential.stat().st_mode & 0o777, 0o600)
                catalog = call('/models')
                self.assertEqual(catalog['models'], [{'value': 'gpt-5.2', 'label': 'Synthetic Model'}])
                self.assertEqual(catalog['default_model'], '')
                entered_catalog = call('/models', body={**selected, 'model': 'gpt-5.2'})
                self.assertEqual(entered_catalog['default_model'], 'gpt-5.2')
                self.assertEqual(call('/test', body=selected)['models'], catalog['models'])
                custom = call('/api/sessions', body={
                    'backend': 'codex', 'codex_provider': 'custom', 'cwd': directory,
                })['session']
                custom_path = '/api/sessions/' + custom['id']
                initial_custom=custom
                self.assertEqual(custom['codex_provider'], 'custom')
                self.assertEqual(custom['codex_provider_catalog']['credential_id'], revision)
                self.assertNotIn('codex_provider_revision', custom)
                detail = call(custom_path)
                self.assertEqual(detail['session'], custom)
                self.assertEqual(detail['events'][0]['session'], custom)
                with connect(origin.replace('http://', 'ws://') + custom_path + '/events?token=provider-test') as stream:
                    self.assertEqual(json.loads(stream.recv(timeout=5))['session'], custom)
                custom = call(custom_path, body={'title': 'Custom saved'}, method='PATCH')['session']
                self.assertEqual(custom['title'], 'Custom saved')
                self.assertEqual(call('/api/sessions?summary=true')['sessions'][0]['id'], custom['id'])
                # Losing the HTTP waiter cannot abandon an accepted credential
                # check or the durable settings application that follows it.
                gate.clear()
                request = http.client.HTTPConnection(origin.removeprefix('http://'), timeout=5)
                request.request('PUT', path, body=json.dumps({**selected, 'api_key': 'synthetic-b', 'verify_connection': True}),
                                headers={'X-AgentsDock-Token': 'provider-test', 'Content-Type': 'application/json'})
                self.assertTrue(entered.wait(timeout=5))
                request.close()
                gate.set()
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline:
                    replaced = call()
                    pending = call(custom_path)['session']['codex_provider_control']
                    if (replaced['credential_id'] != revision and pending['pending']
                            and pending['requested_catalog']['credential_id'] == replaced['credential_id']):
                        break
                    time.sleep(.05)
                self.assertNotEqual(replaced['credential_id'], revision)
                self.assertTrue(replaced['connection_verified'])
                self.assertEqual(counts['b'], 1)
                self.assertTrue(pending['pending'])
                self.assertEqual(pending['requested_catalog']['credential_id'], replaced['credential_id'])
                self.assertEqual(call(custom_path)['session']['codex_provider_catalog']['credential_id'], revision)
                stop()
                start()
                self.assertEqual(call(), replaced)
                forgotten = call(method='DELETE')
                self.assertFalse(forgotten['configured'])
                self.assertFalse(forgotten['has_api_key'])
                self.assertEqual(forgotten, expected())
                disconnected = call(custom_path)['session']
                self.assertFalse(disconnected['codex_provider_catalog']['configured'])
                renamed = call(custom_path, body={'title': 'Disconnected saved'}, method='PATCH')['session']
                self.assertEqual(renamed['title'], 'Disconnected saved')
                # Historical public metadata remains historical after Forget;
                # this never exposes a key or grants runtime credential access.
                self.assertEqual(call(custom_path)['events'][0]['session'], initial_custom)
                self.assertTrue(credential.exists(), 'Forget must retain the revocation/archived credential contract')
                with self.assertRaises(HTTPError) as unavailable:
                    call('/models')
                self.assertEqual(unavailable.exception.code, 409)
                unavailable.exception.close()
                stop()
                start()
                self.assertEqual(call(), forgotten)
            finally:
                gate.set()
                stop()
