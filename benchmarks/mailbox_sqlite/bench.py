#!/usr/bin/env python3
"""Compare complete read receipts on disposable clones of the same SQLite DB.

Linux-only RSS collection uses /usr/bin/time. Native/Python SQLite versions
are reported separately; this is component evidence, not whole-app speed.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / 'server'))
import chat_mailbox
import sqlite3

NOW = '2026-01-01T00:00:00Z'
PAIR = 'pair_' + '1' * 32


def python_worker(database):
    connection = sqlite3.connect(database)
    connection.row_factory = sqlite3.Row
    connection.executescript('PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;')
    pages = []
    started = time.perf_counter()
    for index in range(100_000):
        connection.execute('BEGIN IMMEDIATE')
        with connection:
            page = chat_mailbox.read_sender(connection, target_session_id='recipient', source_session_id='sender',
                                           reader_run_id='benchmark-run', request_id=f'read-{index}',
                                           allowed_pair_ids=[PAIR], now=NOW, limit=25)
        pages.append(page)
        if not page['messages']:
            break
    elapsed = time.perf_counter() - started
    print(json.dumps({'seconds': elapsed, 'sqlite_version': sqlite3.sqlite_version, 'pages': pages}, ensure_ascii=False))
    connection.close()


def normalized_digest(pages):
    receipts = {}
    def normalize(value, key=None):
        if isinstance(value, dict):
            return {key: normalize(item, key) for key, item in value.items()}
        if isinstance(value, list):
            return [normalize(item) for item in value]
        if key == 'read_id' and isinstance(value, str) and value.startswith('mailread_') and len(value) == 41:
            return receipts.setdefault(value, 'receipt-' + str(len(receipts)))
        return value
    payload = json.dumps(normalize(pages), sort_keys=True, ensure_ascii=False, separators=(',', ':')).encode()
    return hashlib.sha256(payload).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--native', type=Path)
    parser.add_argument('--messages', type=int, default=2000)
    parser.add_argument('--runs', type=int, default=3)
    parser.add_argument('--output', type=Path)
    parser.add_argument('--python-worker', type=Path)
    args = parser.parse_args()
    if args.python_worker:
        python_worker(args.python_worker)
        return
    if not args.native or not args.native.is_file() or args.messages < 1 or args.runs < 1:
        parser.error('provide a built native benchmark and positive workload/runs')
    from server.tests.test_chat_mailbox import ChatMailboxTests
    fixture = ChatMailboxTests()
    fixture.setUp()
    try:
        with fixture.transaction():
            for index in range(args.messages):
                fixture.store(f'message-{index}', body='Exact 😀 body\n\x01 ' * 5,
                              source_user_instruction='Synthetic user instruction.')
        fixture.connection.close()
        with tempfile.TemporaryDirectory(prefix='mailbox-comparison-') as directory:
            root = Path(directory)
            samples = {'python': [], 'rust': []}
            digests = set()
            for run in range(args.runs):
                # Alternate execution order; every trial gets a fresh clone.
                for backend in (('python', 'rust') if run % 2 == 0 else ('rust', 'python')):
                    database = root / f'{backend}-{run}.sqlite3'
                    shutil.copy2(fixture.path, database)
                    command = ([sys.executable, str(Path(__file__).resolve()), '--python-worker', str(database)]
                               if backend == 'python' else [str(args.native.resolve()), str(database)])
                    rss = root / f'{backend}-{run}.resources.json'
                    result = subprocess.run(['/usr/bin/time', '-f', '{"user_seconds":%U,"system_seconds":%S,"peak_rss_kib":%M}',
                                             '-o', str(rss), *command], check=True, capture_output=True, text=True, timeout=60)
                    payload = json.loads(result.stdout)
                    if sum(len(page['messages']) for page in payload['pages']) != args.messages:
                        raise RuntimeError('Worker did not consume the complete configured workload')
                    digest = normalized_digest(payload['pages'])
                    digests.add(digest)
                    samples[backend].append({'seconds': payload['seconds'], 'sqlite_version': payload['sqlite_version'],
                                             'pages': len(payload['pages']), 'sha256': digest, **json.loads(rss.read_text())})
            if len(digests) != 1:
                raise RuntimeError('Read receipts differ; performance comparison rejected')
            report = {'messages': args.messages, 'runs': args.runs, 'samples': samples,
                      'median_seconds': {backend: statistics.median(s['seconds'] for s in values)
                                         for backend, values in samples.items()},
                      'scope': 'BEGIN IMMEDIATE + fixed snapshot + bounded read receipts + FULL/WAL commit; excludes startup and final result serialization; RSS/CPU include each worker process lifetime'}
            if args.output:
                args.output.write_text(json.dumps(report, indent=2) + '\n')
            print(json.dumps(report, indent=2))
    finally:
        fixture.doCleanups()


if __name__ == '__main__':
    main()
