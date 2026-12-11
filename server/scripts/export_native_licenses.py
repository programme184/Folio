#!/usr/bin/env python3
"""Collect the pinned Rust dependency license texts for native distributions."""
from __future__ import annotations
import argparse
from pathlib import Path
import tomllib


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check',action='store_true')
    args=parser.parse_args()
    root=Path(__file__).resolve().parents[1]/'rust'
    packages=tomllib.loads((root/'Cargo.lock').read_text())['package']
    registry=Path.home()/'.cargo/registry/src'
    sections=['AgentsDock native modules: pinned third-party license texts.\n\nGenerated from Cargo.lock; includes build dependencies conservatively.\n']
    for package in sorted(packages,key=lambda p:p['name']):
        if not package.get('source','').startswith('registry+'):
            continue
        name=f"{package['name']}-{package['version']}"
        matches=sorted(registry.glob('*/'+name))
        if not matches:raise SystemExit('Missing pinned source; run cargo fetch --locked: '+name)
        source=matches[0]
        metadata=tomllib.loads((source/'Cargo.toml').read_text())['package']
        files=sorted(p for p in source.iterdir() if p.is_file() and p.name.upper().startswith(('LICENSE','COPYING','COPYRIGHT','NOTICE')))
        license_dir=source/'LICENSES'
        if license_dir.is_dir():files.extend(sorted(p for p in license_dir.rglob('*') if p.is_file()))
        if not files:raise SystemExit('Missing bundled license text for '+name)
        sections.append('\n'+'='*72+'\n'+name+'\nDeclared license: '+metadata.get('license','see license file')+'\n')
        for path in files:
            sections.append('\n--- '+str(path.relative_to(source))+' ---\n'+path.read_text().rstrip()+'\n')
    text=''.join(sections)
    output=root/'THIRD_PARTY_NOTICES.txt'
    if args.check:
        if output.read_text()!=text:raise SystemExit('Native dependency notices differ from Cargo.lock')
    else:output.write_text(text)
    print('Verified pinned Rust dependency license texts.')

if __name__=='__main__':main()
