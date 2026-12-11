#!/usr/bin/env python3
"""Compare real host projection paths, including provider fact construction.
No service is launched. Temporary HOME/config/state precede server import.
"""
import argparse
import gc
import json
import os
from pathlib import Path
import statistics
import sys
import tempfile
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--native-pythonpath', type=Path, required=True)
    parser.add_argument('--count', type=int, default=2000)
    parser.add_argument('--runs', type=int, default=5)
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    if args.count < 1 or args.runs < 1:
        parser.error('count/runs must be positive')
    repo = Path(__file__).resolve().parents[2]
    with tempfile.TemporaryDirectory(prefix='session-model-comparison-') as directory:
        root = Path(directory)
        (root / 'home').mkdir(mode=0o700)
        os.environ.update(HOME=str(root/'home'), AGENTSDOCK_STATE_DIR=str(root/'state'),
                          AGENTS_SERVER_CONFIG_DIR=str(root/'config'), CODEX_SESSIONS_ROOT=str(root/'codex'),
                          CLAUDE_PROJECTS_ROOT=str(root/'claude'), AGENTSDOCK_RUST_SESSIONS='1')
        sys.path[:0] = [str(args.native_pythonpath.resolve()), str(repo/'server')]
        import agent_server as server
        native, legacy = server.public_session, server.public_session.__wrapped__
        prompt = 'Shared large prompt.\n' * 5000
        records = [dict(id=f'chat-{i}', title=f'Chat {i}', folder='Straße', backend='codex',
                        system_prompt=prompt, latest_agent_event_seq=i, last_read_agent_event_seq=i-1,
                        latest_non_job_agent_event_seq=i, _non_job_agent_event_checkpoint_seq=i,
                        sort_order=i * 1000.0) for i in range(args.count)]
        report = {'count': args.count, 'runs': args.runs, 'modes': {},
                  'scope': 'Existing Python host, full real projection + provider facts; no HTTP, persistence, SDK turn, startup or encoding. Payload references retained. Not a standalone Rust service benchmark.'}
        for summary in (True, False):
            for row in records[:10]:
                assert native(row, summary=summary) == legacy(row, summary=summary)
                if not summary:
                    assert native(row)['system_prompt'] is row['system_prompt']
            assert [native(row, summary=summary) for row in records] == [legacy(row, summary=summary) for row in records]
            times = {'python': [], 'rust_bridge': []}
            for run in range(args.runs):
                for backend in (('python', 'rust_bridge') if run % 2 == 0 else ('rust_bridge', 'python')):
                    function = native if backend == 'rust_bridge' else legacy
                    gc.collect()
                    start = time.perf_counter()
                    result = [function(row, summary=summary) for row in records]
                    times[backend].append(time.perf_counter() - start)
                    assert len(result) == args.count
                    del result
            report['modes']['summary' if summary else 'detail'] = {
                'samples_seconds': times,
                'median_seconds': {backend: statistics.median(values) for backend, values in times.items()}}
        if args.output:
            args.output.write_text(json.dumps(report, indent=2)+'\n')
        print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
