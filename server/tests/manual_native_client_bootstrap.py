"""Exercise the native server's desktop bootstrap through a disposable Electron.

Requires the source-built agentsd and Electron output. No installed profile,
running user service, provider account or readiness response is modified.
--expect-unavailable verifies the current failure surface, not app readiness.
"""
import argparse
import base64
import json
import os
from pathlib import Path
import select
import signal
import socket
import subprocess
import tempfile
from threading import Event
import time
from urllib.request import Request, urlopen

from websockets.sync.client import connect


def port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def wait(predicate, seconds=30):
    deadline = time.monotonic() + seconds
    last = None
    while time.monotonic() < deadline:
        try:
            result = predicate()
            if result:
                return result
        except Exception as error:
            last = error
        time.sleep(.15)
    raise AssertionError(f'UI condition not observed: {last}')


class Desktop:
    def __init__(self, address):
        self.ws = connect(address)
        self.sequence = 0

    def call(self, method, params=None):
        self.sequence += 1
        self.ws.send(json.dumps({'id': self.sequence, 'method': method, 'params': params or {}}))
        while True:
            response = json.loads(self.ws.recv(timeout=10))
            if response.get('id') == self.sequence:
                if 'error' in response:
                    raise AssertionError(response['error'])
                return response.get('result', {})

    def evaluate(self, expression):
        result = self.call('Runtime.evaluate', {'expression': expression, 'returnByValue': True})
        if result.get('exceptionDetails'):
            raise AssertionError(result['exceptionDetails'])
        return result['result'].get('value')

    def click(self, expression):
        point = self.evaluate('(()=>{const e=' + expression + ';if(!e)return null;'
                              'const r=e.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()')
        assert point, f'UI target absent: {expression}'
        self.call('Input.dispatchMouseEvent', {'type': 'mouseMoved', **point})
        for kind in ('mousePressed', 'mouseReleased'):
            self.call('Input.dispatchMouseEvent', {'type': kind, 'button': 'left', 'clickCount': 1, **point})

    def button(self, text):
        return 'Array.from(document.querySelectorAll("button")).find(e=>e.textContent.trim()===' + json.dumps(text) + ')'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server-binary', type=Path, required=True)
    parser.add_argument('--expect-unavailable', action='store_true')
    parser.add_argument('--native-codex-bin', type=Path,
                        help='Run the standalone server with its opt-in Codex text and queue routes')
    parser.add_argument('--desktop-preview', action='store_true',
                        help='Exercise the loopback-only native Codex desktop preview')
    parser.add_argument('--app-executable', type=Path, help='Use a packaged Electron app')
    parser.add_argument('--restart-mid-turn', action='store_true',
                        help='Verify queue recovery after abrupt and graceful server restarts')
    args = parser.parse_args()
    if args.desktop_preview and (not args.native_codex_bin or args.expect_unavailable):
        parser.error('--desktop-preview requires --native-codex-bin and a successful connection')
    if args.restart_mid_turn and not args.desktop_preview:
        parser.error('--restart-mid-turn requires --desktop-preview')
    os.umask(0o077)
    repo = Path(__file__).resolve().parents[2]
    root = Path(tempfile.mkdtemp(prefix='agentsdock-native-bootstrap-'))
    root.chmod(0o700)
    for name in ('state', 'home', 'app'):
        (root / name).mkdir(mode=0o700)
    debug_port = port()
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(('AGENTSDOCK_', 'ZENITHDOCK_', 'ZENITHBOT_', 'AGENTS_SERVER_'))}
    env.update(HOME=str(root / 'home'), AGENTSDOCK_USER_DATA=str(root / 'app'),
               AGENTSDOCK_DISABLE_LOCAL_SERVER_DISCOVERY='1', AGENTSDOCK_DISABLE_ANALYTICS='1',
               AGENTSDOCK_AGENT_TOKEN='disposable-bootstrap-token', AGENTSDOCK_BACKEND='codex',
               AGENTSDOCK_TEAM_HUB_MODE='disabled')
    for key in ('ELECTRON_RUN_AS_NODE', 'ELECTRON_RENDERER_URL'):
        env.pop(key, None)
    processes, logs = [], []
    desktop = None
    model = None
    model_gate = Event()
    model_gate.set()
    try:
        server_log = (root / 'server.log').open('w')
        logs.append(server_log)
        server_args = [str(args.server_binary.resolve()), 'serve', '--state-dir', str(root / 'state'),
                       '--port', str(port())]
        server_env = env.copy()
        if args.native_codex_bin:
            codex_home = root / 'home' / '.codex'
            codex_home.mkdir(mode=0o700)
            server_args += ['--codex-bin', str(args.native_codex_bin.resolve()), '--codex-home', str(codex_home)]
            server_env['AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND'] = '1'
        if args.desktop_preview:
            from codex_provider import ProviderStore
            from server.tests.native_responses_fixture import KEY, ResponsesFixture
            model = ResponsesFixture(gate=model_gate).__enter__()
            ProviderStore(root / 'state' / 'admin' / 'codex-provider').save({
                'base_url': model.url, 'api_key': KEY, 'model': 'gpt-5.5',
            })
            server_env['AGENTSDOCK_NATIVE_DESKTOP_PREVIEW'] = '1'
        def start_server():
            process = subprocess.Popen(server_args, env=server_env, stdout=subprocess.PIPE,
                                       stderr=server_log, text=True, start_new_session=True)
            processes.append(process)
            logs.append(process.stdout)
            assert select.select([process.stdout], [], [], 15)[0], 'native server did not start'
            return process, json.loads(process.stdout.readline())['address']

        server, address = start_server()
        origin = 'http://' + address
        if args.desktop_preview:
            def create_chat(title):
                req = Request(origin + '/api/sessions', headers={
                    'X-AgentsDock-Token': 'disposable-bootstrap-token', 'Content-Type': 'application/json',
                }, data=json.dumps({'backend': 'codex', 'codex_provider': 'custom',
                                    'title': title, 'cwd': str(root)}).encode())
                with urlopen(req, timeout=10) as response:
                    return json.load(response)['session']
            chat = create_chat('Native Preview Chat')
            create_chat('Other Preview Chat')
        (root / 'app/settings.json').write_text(json.dumps({
            'schemaVersion': 2, 'activeProfileId': 'native-bootstrap', 'profiles': [{
                'id': 'native-bootstrap', 'name': 'Native Bootstrap Test', 'nameSource': 'custom',
                'serverUrl': origin, 'serverUrls': [origin], 'serverSetupComplete': False,
                'createdAt': '2026-12-14T00:00:00Z', 'updatedAt': '2026-12-14T00:00:00Z',
            }]}))
        app_log = (root / 'app.log').open('w')
        logs.append(app_log)
        executable = ([str(args.app_executable.resolve())] if args.app_executable else [
            str(repo / 'electron/node_modules/electron/dist/electron'), str(repo / 'electron/out/main/index.js'),
        ])
        app = subprocess.Popen([
            'xvfb-run', '-a', *executable, '--no-sandbox',
            f'--remote-debugging-port={debug_port}', '--remote-allow-origins=*',
        ], env=env, stdout=app_log, stderr=app_log, start_new_session=True)
        processes.append(app)

        def tab():
            with urlopen(f'http://127.0.0.1:{debug_port}/json/list', timeout=2) as response:
                return next((t for t in json.load(response) if t['type'] == 'page' and t['url'].startswith('file:')), None)

        info = wait(tab)
        desktop = Desktop(info['webSocketDebuggerUrl'])
        desktop.call('Runtime.enable')
        wait(lambda: desktop.evaluate('Boolean(' + desktop.button('Connect manually') + ')'))
        desktop.click(desktop.button('Connect manually'))
        target = 'Array.from(document.querySelectorAll("input")).find(e=>e.type==="password" && /Token/.test(e.placeholder))'
        wait(lambda: desktop.evaluate('Boolean(' + target + ')'))
        desktop.click(target)
        desktop.call('Input.insertText', {'text': 'disposable-bootstrap-token'})
        desktop.click(desktop.button('Connect'))
        if args.expect_unavailable:
            wait(lambda: 'Native client API migration is incomplete' in desktop.evaluate('document.body.innerText'))
            print('Verified real desktop/native HTTP bootstrap rejection; readiness is NOT accepted.', flush=True)
        else:
            wait(lambda: desktop.evaluate('Boolean(document.querySelector(".sidebar"))'))
            assert 'Native client API migration is incomplete' not in desktop.evaluate('document.body.innerText')
            print('Verified desktop connection.', flush=True)
        if args.desktop_preview:
            from server.tests.native_responses_fixture import REPLY
            title = "Array.from(document.querySelectorAll('.sidebar *')).find(e=>e.childElementCount===0&&e.textContent.trim()==='Native Preview Chat')"
            wait(lambda: desktop.evaluate('Boolean(' + title + ')'))
            desktop.click(title)
            composer = """document.querySelector('textarea[aria-label^="Message"]')"""
            wait(lambda: desktop.evaluate('Boolean(' + composer + ')'))
            def send_message(text):
                desktop.click(composer)
                desktop.call('Input.insertText', {'text': text})
                send = "document.querySelector('button.send-button:not([disabled])')"
                wait(lambda: desktop.evaluate('Boolean(' + send + ')'))
                desktop.click(send)

            for index in (1, 2):
                text = f'Native desktop preview message {index}'
                send_message(text)
                wait(lambda: desktop.evaluate('document.body.innerText').count(REPLY) == index)
                assert text in desktop.evaluate('document.body.innerText')
            journal = root / 'state' / 'sessions' / chat['id'] / 'events.jsonl'
            wait(lambda: sum(json.loads(line)['type'] == 'turn_finished'
                             for line in journal.read_text().splitlines()) == 2)
            assert len(model.requests) == 2
            model_gate.clear()
            send_message('Hold this desktop preview turn')
            wait(lambda: len(model.requests) == 3)
            send_message('Run this desktop queued message')
            send_now = desktop.button('Send now')
            wait(lambda: desktop.evaluate('Boolean(' + send_now + ')'))
            desktop.click(send_now)
            wait(lambda: len(model.requests) == 4)
            model_gate.set()
            wait(lambda: desktop.evaluate('document.body.innerText').count(REPLY) == 3)
            records = [json.loads(line) for line in journal.read_text().splitlines()]
            assert len([event for event in records if event['type'] == 'turn_queued']) == 1
            assert len([event for event in records if event['type'] == 'turn_finished' and event['stopped']]) == 1
            registry = root / 'state' / 'sessions.json'
            latest = records[-1]['seq']
            wait(lambda: json.loads(registry.read_text())[chat['id']].get('last_read_agent_event_seq') == latest)
            other = title.replace('Native Preview Chat', 'Other Preview Chat')
            desktop.click(other)
            wait(lambda: REPLY not in desktop.evaluate('document.body.innerText'))
            desktop.click(title)
            wait(lambda: desktop.evaluate('document.body.innerText').count(REPLY) == 3)
            print('Verified desktop sends, rendered replies, busy Send now and persisted read state through isolated Electron and real Codex.', flush=True)
            if args.restart_mid_turn:
                def events():
                    return [json.loads(line) for line in journal.read_text().splitlines()]

                for index, how in enumerate((signal.SIGKILL, signal.SIGTERM), start=1):
                    before = len(model.requests)
                    model_gate.clear()
                    first_prompt = f'Hold a turn until restart {index}'
                    next_prompt = f'Run this queued message after restart {index}'
                    send_message(first_prompt)
                    wait(lambda: len(model.requests) == before + 1)
                    send_message(next_prompt)
                    queued = wait(lambda: next((e for e in events()
                                               if e['type'] == 'turn_queued' and e['prompt'] == next_prompt), None))
                    server.send_signal(how)
                    assert server.wait(timeout=15) == (-signal.SIGKILL if how == signal.SIGKILL else 0)
                    model_gate.set()
                    server, reopened = start_server()
                    assert reopened == address
                    successor = wait(lambda: next((e for e in events() if e['type'] == 'turn_started'
                                                    and e.get('queued_id') == queued['queued_id']), None))
                    answer = wait(lambda: next((e for e in events() if e['type'] == 'assistant_text'
                                                and e['run_id'] == successor['run_id']), None))
                    selector = json.dumps('[data-event-id="' + answer['id'] + '"]')
                    wait(lambda: desktop.evaluate(f'document.querySelector({selector})?.innerText.includes({json.dumps(REPLY)})'), 45)
                    wait(lambda: desktop.evaluate('document.body.innerText.includes("Interrupted by server shutdown")'))
                    records = events()
                    started = [e for e in records if e['type'] == 'turn_started' and e['prompt'] == first_prompt]
                    assert len(started) == 1
                    terminal, = [e for e in records if e['type'] == 'turn_finished' and e['run_id'] == started[0]['run_id']]
                    assert terminal['stopped']
                    marker = 'recovered_after_restart' if how == signal.SIGKILL else 'interrupted_by_shutdown'
                    assert terminal[marker]
                    assert sum(e['type'] == 'turn_started' and e.get('queued_id') == queued['queued_id'] for e in records) == 1
                    assert successor['seq'] > terminal['seq']
                    assert len(model.requests) == before + 2
                    ended = wait(lambda: next((e for e in events()
                                               if e['type'] == 'turn_finished' and e['run_id'] == successor['run_id']), None))
                    wait(lambda: json.loads(registry.read_text())[chat['id']].get('last_read_agent_event_seq') == ended['seq'])
                    print(f'Verified desktop reconnect, interruption and FIFO promotion after {how.name}.', flush=True)
        (root / 'desktop.txt').write_text(desktop.evaluate('document.body.innerText'))
        screenshot = desktop.call('Page.captureScreenshot', {'format': 'png'})
        (root / 'desktop.png').write_bytes(base64.b64decode(screenshot['data']))
        print('Private evidence:', root, flush=True)
    except Exception:
        if desktop:
            (root / 'desktop.txt').write_text(desktop.evaluate('document.body.innerText'))
        print('Private evidence:', root, flush=True)
        raise
    finally:
        model_gate.set()
        if desktop:
            try:
                desktop.call('Browser.close')
            except Exception:
                pass
            desktop.ws.close()
        for process in reversed(processes):
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait(timeout=5)
        for log in logs:
            log.close()
        if model:
            model.__exit__(None, None, None)


if __name__ == '__main__':
    main()
