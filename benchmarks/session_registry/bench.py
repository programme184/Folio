#!/usr/bin/env python3
"""Compare actual awaited mark-read, encoding and atomic snapshot publication.
Every sample uses disposable state. No HTTP, SDK, startup or final decoding is timed.
"""
import argparse
import asyncio
import copy
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time
from unittest.mock import patch


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--native',type=Path,required=True)
    parser.add_argument('--count',type=int,default=500)
    parser.add_argument('--operations',type=int,default=50)
    parser.add_argument('--runs',type=int,default=5)
    parser.add_argument('--output',type=Path)
    args=parser.parse_args()
    if min(args.count,args.operations,args.runs)<1:parser.error('counts must be positive')
    native=args.native.resolve()
    repo=Path(__file__).resolve().parents[2]
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix='session-registry-comparison-') as directory:
        root=Path(directory);(root/'home').mkdir(mode=0o700)
        os.environ.update(HOME=str(root/'home'),AGENTSDOCK_STATE_DIR=str(root/'base'),AGENTS_SERVER_CONFIG_DIR=str(root/'config'),CODEX_SESSIONS_ROOT=str(root/'codex'),CLAUDE_PROJECTS_ROOT=str(root/'claude'))
        for flag in ('JOURNAL_SCAN','STORAGE','IDENTITY','LIFECYCLE','LEDGER','CROSS_CHAT','SESSIONS'):os.environ['AGENTSDOCK_RUST_'+flag]='0'
        sys.path.insert(0,str(repo/'server'))
        import agent_server as server
        records={f'session-{index:04}':{'id':f'session-{index:04}','backend':'codex','latest_agent_event_seq':2**100,'last_read_agent_event_seq':0,'system_prompt':'上下文 😀\n'*100,'unknown_future':{'$serde_json::private::Number':'123'}} for index in range(args.count)}
        samples={'python':[],'rust':[]}
        sizes={'python':[],'rust':[]}
        async def python_trial(state):
            store=server.SessionStore();store.sessions=copy.deepcopy(records)
            with patch.object(server,'STATE_DIR',state),patch.object(server,'SESSIONS_FILE',state/'sessions.json'),patch.object(server,'now_iso',lambda:'2026-12-12T00:00:00Z'):
                started=time.perf_counter()
                for index in range(args.operations):await store.mark_read(f'session-{index%args.count:04}',100+index)
                elapsed=time.perf_counter()-started
                await store.flush_pending_save()
            return {'elapsed_seconds':elapsed,'writes':store.save_write_count,'sessions':json.loads((state/'sessions.json').read_text())}
        for run in range(args.runs):
            results={}
            for backend in (('python','rust') if run%2==0 else ('rust','python')):
                state=root/f'{run}-{backend}';state.mkdir(mode=0o700)
                (state/'sessions.json').write_text(json.dumps(records))
                if backend=='python':result=asyncio.run(python_trial(state))
                else:
                    (state/'.native-registry-fixture').touch(mode=0o600)
                    process=subprocess.run([str(native),str(state),str(args.operations)],env={'PATH':'/nonexistent','HOME':str(root/'home')},capture_output=True,text=True,check=True)
                    result=json.loads(process.stdout)
                    assert json.loads((state/'sessions.json').read_text())==result['sessions']
                assert result['writes']==args.operations,result
                samples[backend].append(result['elapsed_seconds']);results[backend]=result['sessions']
                sizes[backend].append((state/'sessions.json').stat().st_size)
            assert results['python']==results['rust'],'snapshot contract mismatch'
        report={'records':args.count,'operations':args.operations,'runs':args.runs,'samples_seconds':samples,'snapshot_bytes':sizes,'median_seconds':{backend:statistics.median(values) for backend,values in samples.items()},'scope':'Awaited mark-read domain rules, async ownership, full encoding, atomic non-fsync publication; identical complete snapshots and write counts. Excludes imports, startup/load, process/RPC transport, output decoding, HTTP and SDK. Rust also validates its execution-owner fence. Python retains ASCII-escaped JSON; Rust writes UTF-8, so byte sizes differ despite equal parsed snapshots. Component comparison only; no memory or whole-server claim.'}
        text=json.dumps(report,indent=2)+'\n'
        if args.output:args.output.write_text(text)
        print(text,end='')

if __name__=='__main__':main()
