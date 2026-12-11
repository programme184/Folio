#!/usr/bin/env python3
"""Build, check output parity, then time equal synthetic journal workloads."""
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parent
GO = os.environ.get("AGENTSDOCK_BENCH_GO", "go")
RECORDS = int(os.environ.get("AGENTSDOCK_BENCH_RECORDS", "100000"))
PAYLOAD_BYTES = int(os.environ.get("AGENTSDOCK_BENCH_PAYLOAD_BYTES", "1024"))
REPEATS = int(os.environ.get("AGENTSDOCK_BENCH_REPEATS", "3"))


def run(command: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
    return subprocess.run(command, check=True, text=True, capture_output=True, **kwargs)


(ROOT.parents[1] / "dist").mkdir(exist_ok=True)
with tempfile.TemporaryDirectory(prefix="history-bench-", dir=ROOT.parents[1] / "dist") as temporary:
    work = Path(temporary)
    data = work / "events.jsonl"
    run([sys.executable, str(ROOT / "generate.py"), str(data), str(RECORDS), str(PAYLOAD_BYTES)])
    run([GO, "build", "-o", str(work / "go-scan"), str(ROOT / "go_scan.go")])
    run(["cargo", "build", "--release", "--locked", "--manifest-path", str(ROOT / "rust/Cargo.toml")])
    commands = {
        "Python full": [sys.executable, str(ROOT / "python_scan.py"), str(data)],
        "Python projected": [sys.executable, str(ROOT / "python_projected.py"), str(data)],
        "Go": [str(work / "go-scan"), str(data)],
        "Rust": [str(ROOT / "rust/target/release/agentsdock-history-scan-bench"), str(data)],
    }
    expected = None
    for language, command in commands.items():
        result = json.loads(run(command).stdout)
        if expected is None:
            expected = result
        elif result != expected:
            raise SystemExit(f"{language} result disagrees: {result} != {expected}")
    samples: dict[str, list[tuple[float, int]]] = {name: [] for name in commands}
    ordered = list(commands.items())
    for iteration in range(REPEATS):
        for language, command in ordered[iteration % len(ordered):] + ordered[:iteration % len(ordered)]:
            timing = work / "time.txt"
            started = time.perf_counter()
            run(["/usr/bin/time", "-f", "%M", "-o", str(timing), *command])
            elapsed = time.perf_counter() - started
            rss = int(timing.read_text())
            samples[language].append((elapsed, rss))
    print(f"fixture: {RECORDS} events, {data.stat().st_size / 1024 / 1024:.1f} MiB, payload {PAYLOAD_BYTES} B")
    print(f"verified output: {expected}")
    print("language          median wall s  median peak RSS MiB")
    for language, rows in samples.items():
        print(f"{language:<16}  {statistics.median(x[0] for x in rows):>13.3f}  {statistics.median(x[1] for x in rows) / 1024:>19.1f}")
