#!/usr/bin/env python3
"""Collect the pinned Rust dependency license texts for native distributions."""
from __future__ import annotations
import argparse
import hashlib
from pathlib import Path
import tomllib


# The published rsqlite-vfs crate omits its repository-root MIT license.
# Recover only this exact pinned version from its recorded VCS commit.
UPSTREAM_LICENSES = {
    'rsqlite-vfs-0.2.0': (
        'e1c1975c3474cce31722836f101a40ffaf1cc784e4d2f38ce3e77b9712934e78',
        'https://github.com/Spxg/sqlite-wasm-rs/blob/3d8318430bacd7d6a1aafdf5b5e54fb0fee8d451/LICENSE',
    ),
}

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
        # r-efi distributes its license grants and copyright in AUTHORS,
        # headed explicitly by LICENSE:, instead of a LICENSE-named file.
        authors=source/'AUTHORS'
        if authors.is_file() and authors.read_text().startswith('LICENSE:'):
            files.append(authors)
        license_dir=source/'LICENSES'
        if license_dir.is_dir():files.extend(sorted(p for p in license_dir.rglob('*') if p.is_file()))
        upstream=UPSTREAM_LICENSES.get(name)
        if not files and upstream:
            fallback=root/'dependency_licenses'/(name+'.LICENSE')
            if hashlib.sha256(fallback.read_bytes()).hexdigest()!=upstream[0]:
                raise SystemExit('Pinned upstream license changed for '+name)
            files.append(fallback)
        if not files:raise SystemExit('Missing bundled license text for '+name)
        sections.append('\n'+'='*72+'\n'+name+'\nDeclared license: '+metadata.get('license','see license file')+'\n')
        if upstream:
            sections.append('Upstream license source: '+upstream[1]+'\n')
        for path in files:
            label=str(path.relative_to(source)) if path.is_relative_to(source) else 'upstream/LICENSE'
            sections.append('\n--- '+label+' ---\n'+path.read_text().rstrip()+'\n')
    text=''.join(sections)
    output=root/'THIRD_PARTY_NOTICES.txt'
    if args.check:
        if output.read_text()!=text:raise SystemExit('Native dependency notices differ from Cargo.lock')
    else:output.write_text(text)
    print('Verified pinned Rust dependency license texts.')

if __name__=='__main__':main()
