#!/usr/bin/env python3
"""Deterministic synthetic event journal; no user or provider content."""
import json
import sys

path, records, payload_bytes = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
message = "x" * payload_bytes
with open(path, "wb") as target:
    for seq in range(records):
        event = {"id": f"event-{seq:08d}", "seq": seq, "type": "assistant" if seq % 3 == 0 else "tool", "session_id": "benchmark-chat", "run_id": f"run-{seq // 10}", "message": message}
        target.write(json.dumps(event, separators=(",", ":")).encode() + b"\n")
