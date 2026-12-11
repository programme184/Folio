"""Compare native journal recovery with existing disk and JSON semantics."""
import importlib.util
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import agent_server as server


@unittest.skipUnless(importlib.util.find_spec('_agentsdock_journal_scan'),'native extension not built')
class NativeLedgerTests(unittest.TestCase):
    def compare(self,raw,repair):
        results=[]
        with tempfile.TemporaryDirectory(prefix='native-ledger-') as temp:
            for native in (False,True):
                path=Path(temp)/f'{native}.jsonl'
                path.write_bytes(raw);path.with_suffix('.idx').write_bytes(b'stale index')
                with patch.dict(os.environ,{'AGENTSDOCK_RUST_LEDGER':str(int(native))}):
                    result=(server.repair_event_log_tail if repair else server.last_event_seq_from_file)(path)
                results.append((result,path.read_bytes(),path.with_suffix('.idx').exists()))
        self.assertEqual(results[0],results[1])
        return results[1]

    def test_last_sequence_and_repair_share_legacy_json_policy(self):
        tails=[b'{"seq":9}',b'{"seq":true}',b'{"seq":"9"}',b'{"seq":0}',b'{"seq":-1}',
            b'{"seq":1.0}',b'{"seq":9,"seq":false}',b'{"seq":9,"seq":11}',
            b'{"se\\u0071":12}',b'{"seq":'+str(2**100).encode()+b'}',b'{"seq":13,"text":"\\ud800"}',
            b'{"seq":14,"output":NaN}',b'{"seq":15,"output":Infinity}',b'{"seq":16,"text":"\xff"}',
            b'{"seq":17',b'{broken}',b'null',b'[]',b'  ',b'\0\0',b'{"seq":18}   ']
        for tail in tails:
            for ending in (b'',b'\n',b'\r\n'):
                for repair in (False,True):
                    with self.subTest(tail=tail,ending=ending,repair=repair):
                        self.compare(b'{"seq":7}\n'+tail+ending,repair)

    def test_large_lines_and_invalid_trailing_rows(self):
        raw=b'{"seq":33,"payload":{"output":"'+b'x'*(2*1024*1024)+b'"}}\n'
        self.assertEqual(self.compare(raw+b'{bad}\n'*30,False)[0],33)
        self.assertEqual(self.compare(raw[:-1],True)[0],33)
        self.assertEqual(self.compare(raw+b'{"seq":',True)[1],raw)

    def test_python_integer_digit_limit_remains_a_decoder_policy(self):
        if not hasattr(sys,'set_int_max_str_digits'):self.skipTest('no Python integer digit policy')
        previous=sys.get_int_max_str_digits()
        try:
            sys.set_int_max_str_digits(640)
            raw=b'{"seq":'+b'9'*700+b'}'
            self.assertEqual(self.compare(b'{"seq":7}\n'+raw,True)[0],7)
        finally:sys.set_int_max_str_digits(previous)

    def test_base_exception_during_decode_does_not_mutate_tail(self):
        raw=b'{"seq":8}'
        with tempfile.TemporaryDirectory(prefix='native-ledger-') as temp:
            path=Path(temp)/'events.jsonl'
            for native in (False,True):
                path.write_bytes(raw)
                with patch.dict(os.environ,{'AGENTSDOCK_RUST_LEDGER':str(int(native))}),patch.object(json,'loads',side_effect=KeyboardInterrupt):
                    with self.assertRaises(KeyboardInterrupt):server.repair_event_log_tail(path)
                self.assertEqual(path.read_bytes(),raw)
