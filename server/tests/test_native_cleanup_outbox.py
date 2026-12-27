"""Interpreter-free retirement/outbox across actual processes and native HTTP.
Only disposable state is used; source fallback is denied until cleanup settles.
"""
import http.client
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import unittest

DRIVER=os.environ.get('AGENTSDOCK_NATIVE_SESSION_REGISTRY_DRIVER')
BINARY=os.environ.get('AGENTSDOCK_NATIVE_SERVER_BIN')


@unittest.skipUnless(DRIVER and BINARY and Path(DRIVER).is_file() and Path(BINARY).is_file(),'native registry and server binaries required')
class NativeCleanupOutboxTests(unittest.TestCase):
    def setUp(self):
        self.temporary=tempfile.TemporaryDirectory(prefix='native-cleanup-process-');self.addCleanup(self.temporary.cleanup)
        self.root=Path(self.temporary.name);self.state=self.root/'state';self.state.mkdir(mode=0o700)
        (self.state/'.native-registry-fixture').touch(mode=0o600)
        self.env={'PATH':'/nonexistent','HOME':str(self.root),'AGENTSDOCK_AGENT_TOKEN':'synthetic-cleanup-secret'}
        self.processes=[];self.addCleanup(self.stop_all)

    def stop_all(self):
        for process in reversed(self.processes):
            if process.poll() is None:
                os.killpg(process.pid,signal.SIGTERM)
                try:process.wait(timeout=15)
                except subprocess.TimeoutExpired:os.killpg(process.pid,signal.SIGKILL);process.wait(timeout=5)
            for stream in (process.stdin,process.stdout,process.stderr):
                if stream:stream.close()

    def call(self,process,value):
        process.stdin.write(json.dumps(value)+'\n');process.stdin.flush()
        self.assertTrue(select.select([process.stdout],[],[],5)[0],'native registry timed out')
        reply=json.loads(process.stdout.readline());self.assertIn('ok',reply);return reply['ok']

    def seed_pending(self):
        for name in ('files','sessions','code_diffs'):(self.state/name).mkdir(mode=0o700)
        for entry,owner in (('owned','retired'),('peer','peer')):
            path=self.state/'files'/entry;path.mkdir(mode=0o700)
            (path/'meta.json').write_text(json.dumps({'session_id':owner}));(path/'body').write_text('retain '+owner)
        for name in ('sessions','code_diffs'):
            path=self.state/name/'retired';path.mkdir();(path/'body').write_text('owned')
        (self.state/'sessions.json').write_text(json.dumps({'retired':{'id':'retired','backend':'codex'},'peer':{'id':'peer','backend':'codex','_private_future':'not for diagnostics'}}))
        process=subprocess.Popen([DRIVER,str(self.state)],env=self.env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True);self.processes.append(process)
        snapshot=self.call(process,{'op':'snapshot'})
        self.call(process,{'op':'delete_session','id':'retired','transaction':True,'expected_revision':snapshot['revision'],
                           'audits':{},'audit_ids':[],'now':'2026-12-12T00:00:00Z'})
        self.assertEqual(self.call(process,{'op':'snapshot'})['pending_cleanup'],1)
        self.call(process,{'op':'shutdown'});self.assertEqual(process.wait(timeout=10),0)
        self.marker=self.state/'admin/session-cleanups.json';self.assertTrue(self.marker.is_file())

    def start(self):
        process=subprocess.Popen([BINARY,'serve','--state-dir',str(self.state),'--port','0'],env=self.env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True);self.processes.append(process)
        self.assertTrue(select.select([process.stdout],[],[],10)[0],'native startup timed out')
        line=process.stdout.readline();self.assertTrue(line,process.stderr.read() if process.poll() is not None else 'no listening event')
        event=json.loads(line);self.assertFalse(event['client_api_ready']);return process,int(event['address'].rsplit(':',1)[1])

    def request(self,port,path,*,method='GET',headers=()):
        connection=http.client.HTTPConnection('127.0.0.1',port,timeout=5)
        try:
            connection.putrequest(method,path)
            for name,value in headers:connection.putheader(name,value)
            connection.endheaders();response=connection.getresponse();return response.status,response.read()
        finally:connection.close()

    def test_committed_cleanup_survives_process_exit_and_blocks_legacy_startup(self):
        self.seed_pending();snapshot=(self.state/'sessions.json').read_bytes();pending=self.marker.read_bytes()
        repo=Path(__file__).resolve().parents[2];home=self.root/'home';home.mkdir(mode=0o700);(self.root/'tmux').mkdir(mode=0o700)
        env={'PATH':os.environ.get('PATH',''),'HOME':str(home),'PYTHONPATH':str(repo/'server'),'AGENTSDOCK_STATE_DIR':str(self.state),
             'AGENTS_SERVER_CONFIG_DIR':str(self.root/'config'),'CODEX_SESSIONS_ROOT':str(self.root/'codex'),'CLAUDE_PROJECTS_ROOT':str(self.root/'claude'),
             'AGENTSDOCK_AGENT_TOKEN':'synthetic-legacy-secret','AGENTSDOCK_TEAM_HUB_MODE':'disabled','TMUX_TMPDIR':str(self.root/'tmux')}
        for flag in ('JOURNAL_SCAN','STORAGE','IDENTITY','LIFECYCLE','LEDGER','CROSS_CHAT','SESSIONS'):env['AGENTSDOCK_RUST_'+flag]='0'
        refused=subprocess.Popen([sys.executable,str(repo/'server/agent_server.py'),'serve','--bind','127.0.0.1','--port','0'],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True);self.processes.append(refused)
        stdout,stderr=refused.communicate(timeout=15);self.assertNotEqual(refused.returncode,0);self.assertIn('Native session cleanup recovery',stdout+stderr)
        self.assertEqual((self.state/'sessions.json').read_bytes(),snapshot);self.assertEqual(self.marker.read_bytes(),pending);self.assertTrue((self.state/'files/owned/body').exists())
        _,port=self.start();token=[('X-AgentsDock-Token','synthetic-cleanup-secret')]
        self.assertFalse(self.marker.exists());self.assertFalse((self.state/'files/owned').exists());self.assertFalse((self.state/'sessions/retired').exists());self.assertFalse((self.state/'code_diffs/retired').exists());self.assertTrue((self.state/'files/peer/body').exists())
        status,body=self.request(port,'/internal/native/v1/session-registry',headers=token);self.assertEqual(status,200);self.assertEqual(json.loads(body)['pending_cleanup'],0);self.assertNotIn(b'not for diagnostics',body)
        status, body = self.request(port, '/api/health', headers=token)
        self.assertEqual(status, 503)
        self.assertIs(json.loads(body)['client_api_ready'], False)

    def test_failure_is_visible_and_retry_requires_exact_native_authority(self):
        self.seed_pending();retained=self.state/'retained-files';(self.state/'files').rename(retained)
        outside=self.root/'outside';outside.mkdir();(outside/'keep').write_text('preserve');(self.state/'files').symlink_to(outside,target_is_directory=True)
        _,port=self.start();token=[('X-AgentsDock-Token','synthetic-cleanup-secret')];endpoint='/internal/native/v1/session-cleanup/retry'
        status,body=self.request(port,'/internal/native/v1/session-registry',headers=token);self.assertEqual(status,200);self.assertEqual(json.loads(body)['pending_cleanup'],1)
        self.assertEqual(self.request(port,endpoint,method='POST')[0],401)
        self.assertEqual(self.request(port,endpoint,method='POST',headers=token+[('Origin','null')])[0],403)
        self.assertEqual(self.request(port,endpoint,method='POST',headers=[('Authorization','Bearer synthetic-cleanup-secret')])[0],401)
        self.assertTrue(self.marker.exists());self.assertEqual((outside/'keep').read_text(),'preserve')
        (self.state/'files').unlink();retained.rename(self.state/'files')
        status,body=self.request(port,endpoint,method='POST',headers=token);self.assertEqual(status,200);self.assertEqual(json.loads(body),{'attempted':1,'completed':1,'remaining':0,'failed':0})
        self.assertFalse(self.marker.exists());self.assertTrue((self.state/'files/peer/body').exists());self.assertEqual((outside/'keep').read_text(),'preserve')
        status,body=self.request(port,endpoint,method='POST',headers=token);self.assertEqual(status,200);self.assertEqual(json.loads(body)['attempted'],0)
