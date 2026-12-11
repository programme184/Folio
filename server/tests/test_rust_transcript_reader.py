"""Differential checks for the optional native JSONL scanner.

CI/build jobs that compile the extension place it on PYTHONPATH. The normal
Python-only server test run skips this file's cases until then.
"""

import hashlib
import importlib.util
import io
import json
import os
import random
import unittest
from unittest.mock import patch

import transcript_reader as reader


@unittest.skipUnless(importlib.util.find_spec('_agentsdock_journal_scan'),
                     'build server/rust journal_scan extension first')
class RustTranscriptParityTests(unittest.TestCase):
    def scan(self, raw, enabled, **kwargs):
        stream = io.BytesIO(raw)
        with patch.dict(os.environ, {'AGENTSDOCK_RUST_JOURNAL_SCAN': str(int(enabled))}):
            rows = list(reader.jsonl_records(stream, end=len(raw), **kwargs))
        digest = hashlib.sha256()
        result = []
        for value, offset, receipt in rows:
            receipt.update_hash(digest)
            result.append((value, offset, receipt.complete, receipt.blank, receipt.malformed))
        return result, digest.hexdigest()

    def test_mixed_native_records_and_receipts(self):
        rng = random.Random(331)
        rows = [b'\0' * 4000 + b'\n', b'{broken}\n', b'  \n']
        for index in range(100):
            event = {
                'seq': index,
                'text': '中🙂' + str(index),
                'payload': {'output': 'x' * rng.randrange(0, 8192)},
                'message': {'content': [
                    {'type': 'text', 'text': 'visible'},
                    {'type': 'image', 'source': {'data': 'a' * 8000}},
                ]},
            }
            rows.append(json.dumps(event, ensure_ascii=index % 2 == 0).encode() + b'\n')
        raw = b''.join(rows)
        kwargs = {'allow_nul_padding': True, 'max_retained_bytes': 4096}
        self.assertEqual(self.scan(raw, False, **kwargs), self.scan(raw, True, **kwargs))

    def test_error_categories_and_offsets(self):
        cases = [
            (b'{"text":"' + b'x' * 2048 + b'"}\n', {'max_retained_bytes': 512}),
            (b'{}\n{}\n', {'max_records': 1}),
            (b'{"a":1}', {'require_newline': True}),
            (b'{broken}\n', {'strict': True}),
            (b'{"x": [0,1,2]}\n', {'max_nodes': 3}),
        ]
        for raw, options in cases:
            with self.subTest(options=options):
                outcomes = []
                for enabled in (False, True):
                    try:
                        self.scan(raw, enabled, **options)
                    except Exception as error:
                        outcomes.append((type(error), str(error)))
                self.assertEqual(outcomes[0], outcomes[1])

    def test_snapshot_end_excludes_append(self):
        first = b'{"seq":1}\n'
        extra = b'{"seq":2}\n'
        for enabled in (False, True):
            stream = io.BytesIO(first)
            with patch.dict(os.environ, {'AGENTSDOCK_RUST_JOURNAL_SCAN': str(int(enabled))}):
                iterator = reader.jsonl_records(stream, end=len(first))
                self.assertEqual(next(iterator)[0], {'seq': 1})
                stream.seek(0, io.SEEK_END)
                stream.write(extra)
                self.assertEqual(list(iterator), [])

    def test_receipt_hash_truncation_restores_position(self):
        raw = b'{"seq":1}\n'
        for enabled in (False, True):
            with self.subTest(rust=enabled), patch.dict(
                os.environ, {'AGENTSDOCK_RUST_JOURNAL_SCAN': str(int(enabled))}
            ):
                stream = io.BytesIO(raw)
                receipt = next(reader.jsonl_records(stream, end=len(raw)))[2]
                saved = stream.tell()
                stream.truncate(3)
                with self.assertRaisesRegex(ValueError, 'truncated during record hashing'):
                    receipt.update_hash(hashlib.sha256())
                self.assertEqual(stream.tell(), saved)
