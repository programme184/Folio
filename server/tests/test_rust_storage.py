"""Verify actual native filesystem effects, including failure and fsync."""
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch


@unittest.skipUnless(importlib.util.find_spec('_agentsdock_journal_scan'), 'native extension not built')
class RustStorageTests(unittest.TestCase):
    def setUp(self):
        import _agentsdock_journal_scan as native
        self.native = native
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def test_failed_batch_restores_exact_original_bytes(self):
        path = self.root / 'events.jsonl'
        original = b'{"seq":1}\n'
        path.write_bytes(original)
        def records():
            yield b'{"seq":2}\n'
            raise OSError('synthetic source failure')
        with self.assertRaisesRegex(OSError, 'synthetic source failure'):
            self.native.append_journal_batch(path, records())
        self.assertEqual(path.read_bytes(), original)
        self.assertEqual(self.native.append_journal_record(path, b'{"seq":2}\n'), len(original))

    def test_cancelled_batch_rolls_back(self):
        path = self.root / 'events.jsonl'
        path.write_bytes(b'{}\n')
        def records():
            yield b'{"seq":2}\n'
            raise KeyboardInterrupt('cancel')
        with self.assertRaises(KeyboardInterrupt):
            self.native.append_journal_batch(path, records())
        self.assertEqual(path.read_bytes(), b'{}\n')

    def test_atomic_snapshot_and_cleanup_on_failed_replace(self):
        path = self.root / 'sessions.json'
        self.native.write_session_snapshot(path, '{"old":1}', True)
        self.native.write_session_snapshot(path, '{"new":2}', True)
        self.assertEqual(json.loads(path.read_text()), {'new':2})
        directory = self.root / 'cannot-replace'
        directory.mkdir()
        with self.assertRaises(OSError):
            self.native.write_session_snapshot(directory, '{}', True)
        self.assertEqual(sorted(p.name for p in self.root.iterdir()), ['cannot-replace','sessions.json'])
        if os.name == 'posix':
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)

    def test_concurrent_snapshots_never_publish_mixed_bytes(self):
        path = self.root / 'sessions.json'
        errors = []
        def write(number):
            try:
                self.native.write_session_snapshot(path, json.dumps({'number':number,'text':str(number)*10000}), True)
            except BaseException as error:
                errors.append(error)
        threads = [threading.Thread(target=write,args=(i,)) for i in range(8)]
        for thread in threads:thread.start()
        for thread in threads:thread.join()
        self.assertEqual(errors, [])
        value = json.loads(path.read_text())
        self.assertEqual(value['text'], str(value['number'])*10000)
        self.assertEqual(len(list(self.root.iterdir())), 1)

    @unittest.skipUnless(sys.platform == 'linux' and shutil.which('strace'), 'requires Linux strace')
    def test_durable_snapshot_has_file_and_directory_barriers(self):
        path = self.root/'sessions.json'
        trace = self.root/'trace'
        code = 'import _agentsdock_journal_scan as n,sys;n.write_session_snapshot(sys.argv[1],"{}",True)'
        run = subprocess.run(['strace','-e','trace=fsync,rename','-o',str(trace),sys.executable,'-c',code,str(path)],capture_output=True,text=True)
        self.assertEqual(run.returncode,0,run.stderr)
        lines=trace.read_text().splitlines()
        barriers=[i for i,line in enumerate(lines) if line.startswith('fsync(') and '= 0' in line]
        rename=[i for i,line in enumerate(lines) if line.startswith('rename(') and '= 0' in line]
        self.assertEqual(len(barriers),2,lines)
        self.assertEqual(len(rename),1,lines)
        self.assertLess(barriers[0],rename[0]); self.assertLess(rename[0],barriers[1])
