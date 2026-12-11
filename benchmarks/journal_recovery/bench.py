#!/usr/bin/env python3
"""Compare legacy and native journal recovery under the same JSON policy."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import resource
import statistics
import subprocess
import sys
import tempfile
import time


def worker(path,repeats):
    sys.path.insert(0,str(Path(__file__).resolve().parents[2]/'server'))
    import agent_server
    times=[]
    expected=agent_server.last_event_seq_from_file(path)
    for _ in range(repeats):
        start=time.perf_counter();sequence=agent_server.last_event_seq_from_file(path);times.append(time.perf_counter()-start)
        if sequence!=expected:raise RuntimeError('unstable event sequence')
    with path.open('rb') as source:digest=hashlib.file_digest(source,'sha256').hexdigest()
    scale=1 if sys.platform=='darwin' else 1024
    return {'sequence':expected,'source_sha256':digest,'median_seconds':statistics.median(times),
            'min_seconds':min(times),'max_seconds':max(times),'peak_rss_mib':resource.getrusage(resource.RUSAGE_SELF).ru_maxrss*scale/(1024*1024)}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repeats',type=int,default=5)
    parser.add_argument('--worker',type=Path,help=argparse.SUPPRESS)
    args=parser.parse_args()
    if args.repeats<1:parser.error('positive repeat count required')
    if args.worker:
        print(json.dumps(worker(args.worker,args.repeats)))
        return
    report=[]
    with tempfile.TemporaryDirectory(prefix='agentsdock-recovery-bench-') as temp:
        root=Path(temp);home=root/'home';home.mkdir(mode=0o700)
        ordinary=root/'ordinary.jsonl'
        with ordinary.open('w') as stream:
            for seq in range(1,20001):stream.write(json.dumps({'seq':seq,'type':'assistant_text','text':'x'*64},separators=(',',':'))+'\n')
        large=root/'large-invalid-tail.jsonl'
        with large.open('wb') as stream:
            stream.write(b'{"seq":7,"payload":{"output":"'+b'x'*(2*1024*1024)+b'"}}\n')
            stream.write(b'not-json\n'*30000)
        for path,expected in [(ordinary,20000),(large,7)]:
            result={'case':path.stem,'source_bytes':path.stat().st_size,'repeats':args.repeats,'backends':{}}
            for backend in ('python','rust'):
                env={key:os.environ[key] for key in ('PATH','LANG','PYTHONPATH') if key in os.environ}
                env.update({'HOME':str(home),'AGENTSDOCK_STATE_DIR':str(root/f'state-{backend}'),
                    'AGENTS_SERVER_CONFIG_DIR':str(root/f'config-{backend}'),'AGENTSDOCK_TEAM_HUB_MODE':'disabled',
                    'CLAUDE_PROJECTS_ROOT':str(root/'claude'),'CODEX_SESSIONS_ROOT':str(root/'codex'),
                    'AGENTSDOCK_RUST_LEDGER':str(int(backend=='rust'))})
                run=subprocess.run([sys.executable,str(Path(__file__).resolve()),'--worker',str(path),'--repeats',str(args.repeats)],env=env,capture_output=True,text=True,check=True,timeout=120)
                measurements=json.loads(run.stdout)
                if measurements['sequence']!=expected:raise RuntimeError('wrong journal sequence')
                result['backends'][backend]=measurements
            if result['backends']['python']['source_sha256']!=result['backends']['rust']['source_sha256']:raise RuntimeError('source modified')
            report.append(result)
    print(json.dumps(report,indent=2))

if __name__=='__main__':main()
