#!/usr/bin/env python3
"""Inventory the complete registered API in an isolated server process.

No installed server or user state is read. This is a migration coverage artifact,
not an implementation or evidence that a Rust endpoint exists.
"""
from __future__ import annotations
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def feature(path: str) -> str:
    if any(part in path for part in ('secure-peers', 'team-hub', '/team/', 'team-mail', 'teamspace')):
        return 'team'
    if any(part in path for part in ('/shares', '/share/', '/public/', '/interactive/')):
        return 'sharing'
    if any(part in path for part in ('/admin/update', '/admin/restart')):
        return 'updates'
    if '/workspace' in path or '/working-directories' in path or '/diffs/' in path:
        return 'workspace'
    if any(part in path for part in ('/terminal', '/tmux', '/processes', '/ports/')):
        return 'workspace'
    if '/jobs' in path:
        return 'scheduling'
    if any(part in path for part in ('/files', '/artifacts', '/links/file')):
        return 'files'
    if any(part in path for part in ('/codex', '/claude', '/cursor', '/opencode', '/gemini', '/provider', '/runtime/', '/side-chat', '/side-question')):
        return 'providers'
    if any(part in path for part in ('cross-chat', 'handoff', '/inbox')):
        return 'messaging'
    if any(part in path for part in ('/emergency', '/notifications')):
        return 'notifications'
    if '/agent/' in path or '/mcp' in path:
        return 'agent_tools'
    if any(part in path for part in ('/turns', '/queue', '/stop', '/runs/')):
        return 'execution'
    if '/sessions' in path or '/chats' in path or '/search' in path or '/local-sessions' in path:
        return 'chat'
    if '/diagnostics' in path or '/health' in path or '/connection-addresses' in path:
        return 'diagnostics'
    raise ValueError(f'API route needs an explicit feature owner: {path}')


def collect() -> dict:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    import agent_server
    try:
        from fastapi.routing import iter_route_contexts
    except ImportError:
        iter_route_contexts = iter
    rows=[]
    def walk(routes, prefix=''):
        for route in iter_route_contexts(routes):
            path=prefix + (getattr(route,'path',None) or '')
            original=getattr(route,'original_route',route)
            if type(original).__name__ == 'Mount':
                mounted=original.app
                rows.append({'path':path,'methods':[],'transport':'asgi_mount',
                    'handler':getattr(route,'name',None) or type(mounted).__name__,
                    'source_module':type(mounted).__module__,'status_code':None,'feature':feature(path)})
                if getattr(original,'routes',[]):walk(original.routes,path)
                continue
            endpoint=getattr(route,'endpoint',None)
            if endpoint is None:
                continue
            methods=sorted(getattr(route,'methods',None) or [])
            kind='websocket' if 'WebSocket' in type(original).__name__ else 'http'
            # Framework-generated docs routes are not product API contracts.
            if path in {'/openapi.json','/docs','/docs/oauth2-redirect','/redoc'}:
                continue
            source_module=getattr(endpoint,'__module__','')
            owner='sharing' if 'share' in source_module else feature(path)
            rows.append({'path':path,'methods':methods,'transport':kind,
                'handler':getattr(endpoint,'__name__',type(endpoint).__name__),
                'source_module':source_module,
                'status_code':getattr(route,'status_code',None),
                'feature':owner})
    walk(agent_server.app.routes)
    return {'format_version':1,'api_contract_version':agent_server.API_CONTRACT_VERSION,
            'routes':sorted(rows,key=lambda row:(row['path'],row['transport'],row['methods'],row['handler']))}


def main() -> int:
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output',type=Path)
    parser.add_argument('--check',type=Path)
    parser.add_argument('--worker',action='store_true',help=argparse.SUPPRESS)
    args=parser.parse_args()
    if args.worker:
        print(json.dumps(collect(),sort_keys=True,indent=2))
        return 0
    if bool(args.output)==bool(args.check):parser.error('choose --output or --check')
    with tempfile.TemporaryDirectory(prefix='agentsdock-contract-') as temp:
        root=Path(temp)
        environment={key:os.environ[key] for key in ('PATH','LANG','LC_ALL','SYSTEMROOT') if key in os.environ}
        environment.update({'HOME':str(root/'home'), 'XDG_CONFIG_HOME':str(root/'config'),
            'AGENTSDOCK_STATE_DIR':str(root/'state'), 'AGENTS_SERVER_CONFIG_DIR':str(root/'config'),
            'CLAUDE_PROJECTS_ROOT':str(root/'claude'), 'CODEX_SESSIONS_ROOT':str(root/'codex'),
            'AGENTSDOCK_TEAM_HUB_MODE':'disabled','AGENTSDOCK_AGENT_TOKEN':'contract-fixture',
            'AGENTSDOCK_DEFAULT_CWD':str(root/'workspace')})
        if os.name == 'nt':
            environment['USERPROFILE'] = str(root / 'home')
            environment['LOCALAPPDATA'] = str(root / 'local')
            environment['TEMP'] = environment['TMP'] = str(root)
        (root/'home').mkdir(mode=0o700)
        result=subprocess.run([sys.executable,str(Path(__file__).resolve()),'--worker'],env=environment,capture_output=True,text=True,check=True,timeout=60)
        contract=json.loads(result.stdout)
    encoded=json.dumps(contract,sort_keys=True,indent=2)+'\n'
    if args.check:
        if args.check.read_text()!=encoded:
            print('Registered API differs from migration baseline.',file=sys.stderr)
            return 1
    else:
        args.output.parent.mkdir(parents=True,exist_ok=True)
        args.output.write_text(encoded)
    print(f"Verified {len(contract['routes'])} registered routes.")
    return 0

if __name__=='__main__':raise SystemExit(main())
