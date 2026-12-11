import tempfile
import unittest
from pathlib import Path

from jsonl_tail import tail_jsonl_file


class JsonlTailTests(unittest.TestCase):
    def test_bounded_tail_discards_partial_and_invalid_records(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "events.jsonl"
            path.write_bytes(b'{"old":"' + b'x' * 5000 + b'"}\nnot-json\n{"id":"latest"}\n')
            self.assertEqual(tail_jsonl_file(path, limit=2, max_bytes=4096), [{"id": "latest"}])
            self.assertEqual(tail_jsonl_file(path.with_name("missing.jsonl")), [])


if __name__ == "__main__":
    unittest.main()
