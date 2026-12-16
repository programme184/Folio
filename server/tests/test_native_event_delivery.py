"""Real native journal processes: durable SIGKILL recovery and partial writes.

Isolated persistence acceptance only; no provider or desktop success is implied.
"""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_EVENT_DRIVER')


@unittest.skipUnless(DRIVER, 'native event delivery fixture not built')
class NativeEventDeliveryTests(unittest.TestCase):
    def start(self, root):
        (root/'.native-event-fixture').touch(mode=0o600)
        process = subprocess.Popen([DRIVER], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True)
        self.addCleanup(self.close, process)
        initialized = self.op(process, {'state':str(root)})
        self.assertTrue(initialized['initialized'])
        return process, initialized['tip']

    @staticmethod
    def close(process):
        if process.poll() is None: process.kill()
        process.communicate(timeout=5)

    @staticmethod
    def op(process, value):
        process.stdin.write(json.dumps(value)+'\n'); process.stdin.flush()
        line = process.stdout.readline()
        if not line: raise RuntimeError('native journal fixture ended without receipt')
        return json.loads(line)

    @staticmethod
    def event(text='native output'):
        return {'id':'fixture-event','ts':'2030-01-01T00:00:00Z','type':'assistant_text','text':text}

    def test_durable_receipt_survives_sigkill_and_lost_waiter_drains_before_close(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            process, tip=self.start(root); self.assertEqual(tip,'0')
            receipt=self.op(process, {'op':'append','events':[self.event()]})
            self.assertEqual(receipt['result'][0]['seq'],1)
            path=root/'sessions/chat/events.jsonl'; prefix=path.read_bytes()
            process.kill(); process.communicate(timeout=5)
            restarted, tip=self.start(root); self.assertEqual(tip,'1')
            self.assertIn('result',self.op(restarted,{'op':'begin','events':[self.event('owned after waiter loss')]}))
            self.op(restarted,{'op':'drop'})
            self.assertEqual(self.op(restarted,{'op':'close'})['result']['tip'],'2')
            restarted.communicate(timeout=5)
            self.assertTrue(path.read_bytes().startswith(prefix))
            self.assertEqual([json.loads(line)['seq'] for line in path.read_text().splitlines()],[1,2])

    @unittest.skipUnless(os.name=='posix', 'requires POSIX file-size limits')
    def test_actual_partial_disk_write_is_fenced_then_tail_recovers_without_replay(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory); process,_=self.start(root)
            self.assertIn('result', self.op(process,{'op':'append','events':[self.event()]}))
            path=root/'sessions/chat/events.jsonl'; prefix=path.read_bytes()
            self.op(process,{'op':'limit','bytes':len(prefix)+30})
            self.assertIn('error',self.op(process,{'op':'append','events':[self.event('x'*1024)]}))
            partial=path.read_bytes(); self.assertEqual(len(partial),len(prefix)+30)
            self.assertTrue(partial.startswith(prefix))
            self.assertIn('error',self.op(process,{'op':'append','events':[self.event('must never replay')]}))
            self.assertEqual(path.read_bytes(),partial)
            self.assertIn('error',self.op(process,{'op':'close'}))
            process.communicate(timeout=5)
            restarted,tip=self.start(root); self.assertEqual(tip,'1')
            self.assertEqual(path.read_bytes(),prefix)
            self.assertEqual(self.op(restarted,{'op':'append','events':[self.event('explicit new event')]})['result'][0]['seq'],2)
            self.op(restarted,{'op':'close'}); restarted.communicate(timeout=5)
            self.assertEqual([json.loads(line)['seq'] for line in path.read_text().splitlines()],[1,2])

    @unittest.skipUnless(os.name=='posix', 'requires POSIX file-size limits')
    def test_failed_batch_keeps_its_complete_prefix_without_replaying_the_unknown_suffix(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory); process,_=self.start(root)
            path=root/'sessions/chat/events.jsonl'
            first=self.event('complete but not acknowledged')
            stored={**first,'session_id':'chat','seq':1}
            prefix=(json.dumps(stored,sort_keys=True,separators=(',',':'))+'\n').encode()
            self.op(process,{'op':'limit','bytes':len(prefix)+30})
            self.assertIn('error',self.op(process,{'op':'append','events':[first,self.event('x'*1024)]}))
            self.assertTrue(path.read_bytes().startswith(prefix))
            process.kill(); process.communicate(timeout=5)
            restarted,tip=self.start(root); self.assertEqual(tip,'1')
            self.assertEqual(path.read_bytes(),prefix)
            self.assertEqual(self.op(restarted,{'op':'append','events':[self.event('explicit new event')]})['result'][0]['seq'],2)
            self.op(restarted,{'op':'close'}); restarted.communicate(timeout=5)
            self.assertEqual([json.loads(line)['text'] for line in path.read_text().splitlines()],
                             ['complete but not acknowledged','explicit new event'])
