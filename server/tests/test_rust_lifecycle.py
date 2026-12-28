"""Native state ownership against legacy flock and actual server processes."""
import gc
import http.client
import importlib.util
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

import server_instances as instances


@unittest.skipUnless(importlib.util.find_spec('_agentsdock_journal_scan'), 'native extension not built')
class NativeLifecycleTests(unittest.TestCase):
    def setUp(self):
        self.temporary=tempfile.TemporaryDirectory(prefix='native-lifecycle-')
        self.addCleanup(self.temporary.cleanup)
        self.root=Path(self.temporary.name)
        # Embedded Windows Python ignores PYTHONPATH. Load the same test
        # extension and server checkout in each isolated child interpreter.
        extension = importlib.util.find_spec('_agentsdock_journal_scan')
        paths = [str(Path(extension.origin).parent), str(Path(instances.__file__).parent)]
        self.bootstrap = f'import sys; sys.path[:0] = {paths!r}; '

    def acquire(self,native):
        with patch.dict(os.environ,{'AGENTSDOCK_RUST_LIFECYCLE':str(int(native))}):
            return instances.acquire_state_lock(self.root/'state')

    def contender(self,native):
        code='''import pathlib,sys,server_instances
try:
    lease=server_instances.acquire_state_lock(pathlib.Path(sys.argv[1]))
except ValueError:
    raise SystemExit(23)
lease.__exit__(None,None,None)
'''
        env={**os.environ,'AGENTSDOCK_RUST_LIFECYCLE':str(int(native))}
        return subprocess.run([sys.executable,'-c',self.bootstrap + code,str(self.root/'state')],env=env,capture_output=True,text=True,timeout=10)

    def test_legacy_and_native_exclude_each_other_across_processes(self):
        for native in (False,True):
            with self.subTest(owner_native=native):
                lease=self.acquire(native)
                try:self.assertEqual(self.contender(not native).returncode,23)
                finally:lease.__exit__(None,None,None)
                self.assertEqual(self.contender(not native).returncode,0)

    def test_lock_inode_is_retained_and_drop_releases_it(self):
        lease=self.acquire(True)
        path=self.root/'state/.server-process.lock'
        inode=path.stat().st_ino
        del lease;gc.collect()
        lease=self.acquire(False)
        lease.__exit__(None,None,None)
        self.assertEqual(path.stat().st_ino,inode)
        if os.name == 'nt':
            import windows_workspace
            with path.open('rb') as lock:
                windows_workspace.require_private(lock.fileno())
        else:
            self.assertEqual(path.stat().st_mode & 0o777,0o600)

    def test_exec_child_does_not_inherit_state_lease(self):
        lease=self.acquire(True)
        child=subprocess.Popen([sys.executable,'-c','import time;print("ready",flush=True);time.sleep(30)'],close_fds=False,stdout=subprocess.PIPE,text=True)
        try:
            self.assertEqual(child.stdout.readline().strip(),'ready')
            lease.__exit__(None,None,None)
            legacy=self.acquire(False)
            legacy.__exit__(None,None,None)
        finally:
            child.terminate();child.wait(timeout=5)
            child.stdout.close()
            lease.__exit__(None,None,None)

    def test_real_server_startup_refuses_second_owner(self):
        # Use only synthetic configuration and state, and a disposable port.
        listener=socket.socket();listener.bind(('127.0.0.1',0));port=listener.getsockname()[1];listener.close()
        home=self.root/'home';home.mkdir(mode=0o700)
        state=self.root/'state'
        env={key:os.environ[key] for key in ('PATH','LANG','PYTHONPATH') if key in os.environ}
        env.update({'HOME':str(home),'AGENTSDOCK_STATE_DIR':str(state),'AGENTS_SERVER_CONFIG_DIR':str(self.root/'config'),
            'CLAUDE_PROJECTS_ROOT':str(self.root/'claude'),'CODEX_SESSIONS_ROOT':str(self.root/'codex'),
            'AGENTSDOCK_RUST_LIFECYCLE':'1','AGENTSDOCK_AGENT_TOKEN':'lease-fixture','AGENTSDOCK_TEAM_HUB_MODE':'disabled'})
        command=[sys.executable,str(Path(instances.__file__).with_name('agent_server.py')),'serve','--bind','127.0.0.1','--port',str(port)]
        if os.name == 'nt':
            env.update(SYSTEMROOT=os.environ['SYSTEMROOT'], USERPROFILE=str(home),
                       LOCALAPPDATA=str(home/'local'), TEMP=str(self.root), TMP=str(self.root))
            command[1:1] = ['-c', self.bootstrap + 'import runpy; sys.argv.pop(0); runpy.run_path(sys.argv[0],run_name="__main__")']
        def health():
            conn=http.client.HTTPConnection('127.0.0.1',port,timeout=1)
            try:
                conn.request('GET','/api/health',headers={'X-AgentsDock-Token':'lease-fixture'})
                response=conn.getresponse();payload=response.read()
                return response.status,json.loads(payload)
            finally:conn.close()
        # File-backed logs avoid a blocked subprocess pipe during startup.
        with (self.root/'server.log').open('w+') as log:
            server=subprocess.Popen(command,env=env,stdout=log,stderr=log)
            try:
                deadline=time.monotonic()+15
                while time.monotonic()<deadline:
                    if server.poll() is not None:
                        log.seek(0);self.fail(log.read())
                    try:
                        if health()[0]==200:break
                    except (OSError,ValueError):pass
                    time.sleep(0.05)
                else:self.fail('isolated server did not become ready')
                second=subprocess.run(command,env=env,capture_output=True,text=True,timeout=10)
                self.assertNotEqual(second.returncode,0)
                self.assertIn('Another process owns',second.stderr)
                self.assertEqual(health()[0],200)
            finally:
                server.terminate()
                try:server.wait(timeout=10)
                except subprocess.TimeoutExpired:server.kill();server.wait(timeout=5)
        lease=self.acquire(False)
        lease.__exit__(None,None,None)
