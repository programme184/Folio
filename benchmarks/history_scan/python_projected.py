#!/usr/bin/env python3
"""Current AgentsServer bounded parser with retained journal fields."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "server"))
from transcript_reader import jsonl_records

path = Path(sys.argv[1])
count = seq_sum = id_bytes = assistant = 0
with path.open("rb") as source:
    for event, _, _ in jsonl_records(source, end=path.stat().st_size, project=False,
                                     retained_fields=frozenset({"id", "seq", "type"}),
                                     deadline=float("inf"), max_nodes=None, max_depth=512):
        if not event or not isinstance(event.get("id"), str) or not isinstance(event.get("seq"), int) or not isinstance(event.get("type"), str):
            continue
        count += 1
        seq_sum += event["seq"]
        id_bytes += len(event["id"].encode("utf-8"))
        assistant += event["type"] == "assistant"
print(json.dumps(dict(count=count, seq_sum=seq_sum, id_bytes=id_bytes, assistant=assistant)))
