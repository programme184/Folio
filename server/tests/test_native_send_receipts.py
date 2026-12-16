"""Real-process native send acceptance: coalescing, legacy records and SIGKILL.

The marked action writes an admission event, not a provider/desktop turn.
"""
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import time
import unittest

DRIVER=os.environ.get('AGENTSDOCK_NATIVE_RECEIPT_DRIVER')
REQUEST='request_1234'
FP='a'*64


@unittest.skipUnless(DRIVER,'native send receipt fixture not built')
class NativeSendReceiptTests(unittest.TestCase):
    def setUp(self):
        previous=os.umask(0o077);self.addCleanup(os.umask,previous)

    def start(self,root):
        (root/'.native-receipt-fixture').touch(mode=0o600)
        process=subprocess.Popen([DRIVER],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        self.addCleanup(self.close,process)
        self.assertTrue(self.op(process,{'state':str(root)})['initialized']);return process

    @staticmethod
    def close(process):
        if process.poll() is None:process.kill()
        process.communicate(timeout=5)

    @staticmethod
    def op(process,value):
        process.stdin.write(json.dumps(value)+'\n');process.stdin.flush()
        if not select.select([process.stdout],[],[],10)[0]:raise RuntimeError('native receipt fixture response timed out')
        line=process.stdout.readline()
        if not line:raise RuntimeError('native receipt fixture ended without response')
        return json.loads(line)

    def admitted(self,root):
        marker=root/('admitted-'+REQUEST);deadline=time.monotonic()+10
        while not marker.exists() and time.monotonic()<deadline:time.sleep(.01)
        self.assertTrue(marker.exists(),'native action never committed admission')

    @staticmethod
    def receipt(root):return root/'sessions/chat/turn-receipts'/f'{REQUEST}.json'

    def test_concurrent_same_id_outlives_waiter_loss_and_joined_shutdown(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);process=self.start(root)
            self.op(process,{'op':'begin','name':'first','pause':True});self.admitted(root)
            self.assertEqual(json.loads(self.receipt(root).read_text())['status'],'pending')
            self.op(process,{'op':'begin','name':'duplicate'})
            self.assertEqual(self.op(process,{'op':'begin','name':'conflict','fingerprint':'b'*64})['error']['status'],409)
            self.op(process,{'op':'drop','name':'first'})
            self.op(process,{'op':'begin_shutdown'});self.op(process,{'op':'drop_shutdown'})
            self.assertEqual(self.op(process,{'op':'begin','name':'closed','request_id':'request_5678'})['error']['status'],503)
            self.op(process,{'op':'release','name':'first'})
            self.assertIn('result',self.op(process,{'op':'shutdown'}))
            self.assertEqual(self.op(process,{'op':'wait','name':'duplicate'})['result'],{'run_id':'run-'+REQUEST,'queued':False})
            self.assertEqual((root/'actions.log').read_text().splitlines(),[REQUEST])
            self.op(process,{'op':'close'});process.communicate(timeout=5)

    def test_sigkill_after_admission_recovers_receipt_without_executing_action_again(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);process=self.start(root)
            self.op(process,{'op':'begin','pause':True});self.admitted(root)
            self.assertEqual(json.loads(self.receipt(root).read_text())['status'],'pending')
            process.kill();process.communicate(timeout=5)
            restarted=self.start(root);self.op(restarted,{'op':'begin'})
            self.assertEqual(self.op(restarted,{'op':'wait'})['result'],{'run_id':'run-'+REQUEST,'queued':False})
            self.assertEqual((root/'actions.log').read_text().splitlines(),[REQUEST])
            self.assertEqual(json.loads(self.receipt(root).read_text())['status'],'accepted')
            self.op(restarted,{'op':'close'});restarted.communicate(timeout=5)

    def test_legacy_accepted_receipt_returns_ids_without_stale_session_or_rewriting_record(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);path=self.receipt(root);path.parent.mkdir(parents=True,mode=0o700)
            value={'request_id':REQUEST,'fingerprint':FP,'journal':None,'status':'accepted',
                   'response':{'run_id':'legacy-run','queued':False,'session':{'private':'must-not-return'}}}
            path.write_text(json.dumps(value));original=path.read_bytes();process=self.start(root)
            self.op(process,{'op':'begin'})
            self.assertEqual(self.op(process,{'op':'wait'})['result'],{'run_id':'legacy-run','queued':False})
            self.assertEqual(path.read_bytes(),original);self.assertFalse((root/'actions.log').exists())
            self.op(process,{'op':'close'});process.communicate(timeout=5)

    def test_legacy_pending_queue_transition_recovers_original_acceptance(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);path=self.receipt(root);path.parent.mkdir(parents=True,mode=0o700)
            journal=root/'sessions/chat/events.jsonl';journal.write_text('');stamp=journal.stat()
            value={'request_id':REQUEST,'fingerprint':FP,'journal':[stamp.st_dev,stamp.st_ino,stamp.st_size,stamp.st_mtime_ns],'status':'pending','future_field':'preserved'}
            path.write_text(json.dumps(value))
            events=[{'session_id':'chat','type':'turn_queued','client_request_id':REQUEST,'queued_id':'legacy-queue','position':2},
                    {'session_id':'chat','type':'turn_started','client_request_id':REQUEST,'queued_id':'legacy-queue','run_id':'legacy-run'}]
            journal.write_text(''.join(json.dumps(event)+'\n' for event in events));original=journal.read_bytes()
            process=self.start(root);self.op(process,{'op':'begin'})
            self.assertEqual(self.op(process,{'op':'wait'})['result'],{'queued':True,'queued_id':'legacy-queue','position':2})
            self.assertFalse((root/'actions.log').exists());self.assertEqual(journal.read_bytes(),original)
            self.assertEqual(json.loads(path.read_text())['future_field'],'preserved')
            self.op(process,{'op':'close'});process.communicate(timeout=5)

    def test_uncertain_pending_receipt_preserves_evidence_and_never_invokes_action(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);path=self.receipt(root);path.parent.mkdir(parents=True,mode=0o700)
            journal=root/'sessions/chat/events.jsonl';journal.write_text('');stamp=journal.stat()
            value={'request_id':REQUEST,'fingerprint':FP,'journal':[stamp.st_dev,stamp.st_ino,0,stamp.st_mtime_ns],'status':'pending'}
            path.write_text(json.dumps(value));journal.write_bytes(b'{"client_request_id":')
            before=path.read_bytes();original=journal.read_bytes();process=self.start(root)
            self.op(process,{'op':'begin'})
            self.assertEqual(self.op(process,{'op':'wait'})['error']['status'],409)
            self.assertFalse((root/'actions.log').exists());self.assertEqual(path.read_bytes(),before);self.assertEqual(journal.read_bytes(),original)
            self.op(process,{'op':'close'});process.communicate(timeout=5)
