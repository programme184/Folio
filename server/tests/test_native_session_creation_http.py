"""Real authenticated HTTP and process restart; no server/provider mocks."""
import concurrent.futures
import datetime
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
class NativeCreationHttpTests(unittest.TestCase):
    def test_create_validate_list_detail_and_restart(self):
        with tempfile.TemporaryDirectory(prefix='native-create-http-') as directory:
            state = Path(directory) / 'state'
            state.mkdir(mode=0o700)
            process = None

            def start():
                nonlocal process, origin
                process = subprocess.Popen(
                    [SERVER, 'serve', '--state-dir', str(state)],
                    env={**os.environ, 'AGENTSDOCK_AGENT_TOKEN': 'creation-test', 'AGENTSDOCK_BACKEND': 'codex'},
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                line = process.stdout.readline()
                self.assertTrue(line, 'server did not listen')
                origin = 'http://' + json.loads(line)['address']

            def stop():
                if process and process.poll() is None:
                    process.send_signal(signal.SIGTERM)
                    self.assertEqual(process.wait(timeout=15), 0)
                if process:
                    process.stdout.close()
                    process.stderr.close()

            def call(path='/api/sessions', body=None, token=True, method=None):
                headers = {'Content-Type': 'application/json'}
                if token:
                    headers['Authorization'] = 'Bearer creation-test'
                req = Request(origin + path, headers=headers, method=method,
                              data=None if body is None else json.dumps(body).encode())
                with urlopen(req, timeout=15) as response:
                    return json.load(response)

            origin = ''
            try:
                start()
                for body, status in [([], 422), ({'backend': 'invalid'}, 400),
                                     ({'ask_only': 'true'}, 422),
                                     ({'codex_sandbox_mode': 'invalid'}, 400),
                                     ({'subagent_limit': 0}, 422),
                                     ({'codex_thread_id': 'existing'}, 503),
                                     ({'codex_provider': 'custom'}, 409),
                                     ({'cwd': str(state / 'missing')}, 400)]:
                    with self.subTest(body=body), self.assertRaises(HTTPError) as rejected:
                        call(body=body)
                    self.assertEqual(rejected.exception.code, status)
                    rejected.exception.close()
                with self.assertRaises(HTTPError) as denied:
                    call(body={}, token=False)
                self.assertEqual(denied.exception.code, 401)
                denied.exception.close()
                self.assertEqual(call(), {'sessions': []})
                # A genuine filesystem failure must not publish a partial row.
                (state / 'sessions').write_text('blocked')
                with self.assertRaises(HTTPError) as failed:
                    call(body={'cwd': directory})
                self.assertEqual(failed.exception.code, 500)
                failed.exception.close()
                self.assertEqual(call(), {'sessions': []})
                (state / 'sessions').unlink()
                snapshot = state / 'sessions.json'
                backup = state / 'snapshot-backup'
                snapshot.rename(backup)
                snapshot.mkdir(mode=0o700)
                with self.assertRaises(HTTPError) as failed_save:
                    call(body={'cwd': directory})
                self.assertEqual(failed_save.exception.code, 500)
                failed_save.exception.close()
                self.assertEqual(call(), {'sessions': []})
                snapshot.rmdir()
                backup.rename(snapshot)
                with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
                    created = list(pool.map(lambda n: call(body={
                        'title': f'HTTP chat {n}', 'cwd': directory,
                        'provider_jobs_access': 'blocked',
                    })['session'], range(4)))
                created.append(call(body={'cwd': directory})['session'])
                for backend in ('claude', 'cursor', 'opencode', 'gemini'):
                    created.append(call(body={'cwd': directory, 'backend': backend})['session'])
                ids = {s['id'] for s in created}
                self.assertEqual(len(ids), 9)
                for session in created:
                    self.assertEqual(len(session['id']), 32)
                    datetime.datetime.fromisoformat(session['created_at'])
                    self.assertFalse(any(k.startswith('_') for k in session))
                    detail = call('/api/sessions/' + session['id'] + '?page_mode=semantic')
                    self.assertEqual(detail['session'], session)
                    self.assertEqual(detail['latest_seq'], 1)
                    self.assertEqual(detail['event_count'], 1)
                    event, = detail['events']
                    self.assertEqual(event['type'], 'session_created')
                    self.assertEqual(event['session'], session)
                    self.assertTrue(event['id'])
                    self.assertEqual(session['provider_jobs_access'], 'full' if session['title'] == 'New chat' else 'blocked')
                self.assertEqual({s['id'] for s in call('/api/sessions?summary=true')['sessions']}, ids)
                self.assertEqual({s['id'] for s in call()['sessions']}, ids)
                disk = json.loads((state / 'sessions.json').read_text())
                self.assertEqual(set(disk), ids)
                self.assertEqual(len({s['sort_order'] for s in disk.values()}), 9)
                # The maintained host is the wire-contract oracle, separately
                # for every backend and for both summary and detail responses.
                reference = subprocess.run([
                    sys.executable, '-c',
                    'import agent_server,json,sys; rows=json.load(sys.stdin); '
                    'print(json.dumps({row["id"]: '
                    '[agent_server.public_session(row), '
                    'agent_server.public_session(row,summary=True)] for row in rows}))',
                ], input=json.dumps(list(disk.values())), text=True, capture_output=True,
                    check=True, timeout=30, env={**os.environ,
                        'AGENTSDOCK_STATE_DIR': str(Path(directory) / 'reference-state'),
                        'AGENTSDOCK_BACKEND': 'codex',
                        'PYTHONPATH': str(Path(__file__).resolve().parents[1])})
                expected = json.loads(reference.stdout)
                summary = {s['id']: s for s in call('/api/sessions?summary=true')['sessions']}
                for session in created:
                    with self.subTest(backend=session['backend']):
                        self.assertEqual(session, expected[session['id']][0])
                        self.assertEqual(summary[session['id']], expected[session['id']][1])
                updated = []
                for session in created:
                    path = '/api/sessions/' + session['id']
                    other = 'claude' if session['backend'] == 'codex' else 'codex'
                    for patch in ({'backend': other}, {'backend': session['backend']},
                                  {'pinned': True}, {'archived': True},
                                  {'archived': False, 'pinned': False},
                                  {'title': 'Updated ' + session['id'], 'folder': 'HTTP settings',
                                   'model': 'saved-model', 'effort': 'high',
                                   'codex_sandbox_mode': 'read-only',
                                   'provider_jobs_access': 'blocked', 'system_prompt': ' saved prompt '}):
                        saved = call(path, body=patch, method='PATCH')['session']
                        self.assertEqual(call(path)['session'], saved)
                    self.assertEqual(saved['system_prompt'], 'saved prompt')
                    self.assertEqual(saved['provider_jobs_access'], 'blocked')
                    self.assertEqual(saved['codex_sandbox_mode'], 'read-only')
                    self.assertEqual(saved['effort'], 'high')
                    updated.append(saved)
                created = updated
                path = '/api/sessions/' + created[0]['id']
                pages = [
                    ('?limit=1&before=3', [2], 2, 1, 0),
                    ('?after=1&limit=1', [2], 2, 0, 1),
                    ('?visible=true&after=1&limit=1', [3], 2, 0, 1),
                    ('?compact=true', [], 0, 0, 0),
                    ('?page_mode=%20SEMANTIC%20&limit=1', [3], 3, 2, 0),
                    ('?page_mode=semantic&semantic_before=3&limit=1', [2], 3, 1, 0),
                    ('?page_mode=semantic&before=2', [1], 3, 0, 0),
                ]
                for query, seqs, count, omitted_before, omitted_after in pages:
                    with self.subTest(query=query):
                        page = call(path + query)
                        self.assertEqual([event['seq'] for event in page['events']], seqs)
                        self.assertEqual(page['latest_seq'], 3)
                        self.assertEqual(page['event_count'], count)
                        self.assertEqual(page['events_omitted_before'], omitted_before)
                        self.assertEqual(page['events_omitted_after'], omitted_after)
                        if 'page_mode' in query:
                            self.assertEqual(page['semantic_total'], count)
                            self.assertEqual(page['semantic_item_count'], len(seqs))
                            self.assertEqual(page['semantic_omitted_before'], omitted_before)
                            self.assertEqual(page['semantic_omitted_after'], omitted_after)
                            self.assertEqual(page['next_semantic_before'],
                                             seqs[0] if omitted_before else None)
                for patch in ({'pinned': 'true'}, {'codex_sandbox_mode': 'invalid'},
                              {'provider_connection': 'custom'}, {'id': 'replacement'}):
                    with self.assertRaises(HTTPError) as rejected_patch:
                        call(path, body=patch, method='PATCH')
                    rejected_patch.exception.close()
                    self.assertEqual(call(path)['session'], created[0])
                snapshot.rename(backup)
                snapshot.mkdir(mode=0o700)
                with self.assertRaises(HTTPError) as failed_update:
                    call(path, body={'provider_jobs_access': 'full'}, method='PATCH')
                self.assertEqual(failed_update.exception.code, 500)
                failed_update.exception.close()
                self.assertEqual(call(path)['session'], created[0])
                snapshot.rmdir()
                backup.rename(snapshot)
                # Explicit retry succeeds after restoring only the failed path.
                created[0] = call(path, body={'provider_jobs_access': 'full'}, method='PATCH')['session']
                unread = call(path + '/unread', body={})['session']
                self.assertTrue(unread['manual_unread'])
                read = call(path + '/read', body={'last_read_agent_event_seq': 3})['session']
                self.assertFalse(read['manual_unread'])
                self.assertEqual(read['last_read_agent_event_seq'], 3)
                for bad in (-1, 99, True):
                    with self.assertRaises(HTTPError) as rejected_read:
                        call(path + '/read', body={'last_read_agent_event_seq': bad})
                    rejected_read.exception.close()
                    self.assertEqual(call(path)['session'], read)
                created[0] = call(path + '/unread', body={})['session']
                ordered = call(path + '/order', body={
                    'target_id': created[1]['id'], 'placement': 'after',
                })['sessions']
                order_ids = [s['id'] for s in ordered]
                self.assertEqual(order_ids.index(created[0]['id']), order_ids.index(created[1]['id']) + 1)
                by_id = {s['id']: s for s in ordered}
                created = [by_id[s['id']] for s in created]
                stop()
                start()
                self.assertEqual({s['id'] for s in call('/api/sessions?summary=true')['sessions']}, ids)
                for session in created:
                    detail = call('/api/sessions/' + session['id'])
                    self.assertEqual(detail['session'], session)
                    self.assertEqual([event['type'] for event in detail['events']],
                                     ['session_created', 'backend_changed', 'backend_changed'])
                with self.assertRaises(HTTPError) as unavailable:
                    call('/api/health')
                self.assertEqual(unavailable.exception.code, 503)
                unavailable.exception.close()
                process.kill()
                process.wait(timeout=10)
                stop()
                start()
                self.assertEqual({s['id'] for s in call()['sessions']}, ids)
                for session in created:
                    self.assertEqual(call('/api/sessions/' + session['id'])['session'], session)
            finally:
                stop()
