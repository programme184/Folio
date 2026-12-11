#!/usr/bin/env python3
"""Full JSONL event decoding baseline for the AgentsServer journal shape."""
import json
import sys


def scan(path: str) -> dict[str, int]:
    count = seq_sum = id_bytes = assistant = 0
    with open(path, "rb") as source:
        for line in source:
            try:
                event = json.loads(line)
            except (ValueError, UnicodeError):
                continue
            if not isinstance(event, dict):
                continue
            if not isinstance(event.get("id"), str) or not isinstance(event.get("seq"), int) or not isinstance(event.get("type"), str):
                continue
            count += 1
            seq_sum += event["seq"]
            id_bytes += len(event["id"].encode("utf-8"))
            assistant += event["type"] == "assistant"
    return dict(count=count, seq_sum=seq_sum, id_bytes=id_bytes, assistant=assistant)


if __name__ == "__main__":
    print(json.dumps(scan(sys.argv[1]), sort_keys=True))
