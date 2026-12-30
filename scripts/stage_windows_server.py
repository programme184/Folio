"""Stage the Windows service and a matching, LF-only SSH payload."""
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
DEST = ROOT / 'electron/build/folio-server'
PYTHON = 'https://www.python.org/ftp/python/3.12.10/python-3.12.10-embed-amd64.zip'
SHA256 = '4acbed6dd1c744b0376e3b1cf57ce906f9dc9e95e68824584c8099a63025a3c3'


def stage(temp):
    source = temp / 'server'
    subprocess.run(['git', '-c', 'core.autocrlf=false', 'archive', '-o', str(temp/'src.tar'), 'HEAD', 'server'], cwd=ROOT, check=True)
    with tarfile.open(temp/'src.tar') as archive:
        executable = {m.name[7:] for m in archive if m.isfile() and m.mode & 0o111}
        archive.extractall(temp, filter='data')
    version = (source/'VERSION').read_text().strip()
    if version != json.loads((ROOT/'electron/package.json').read_text('utf8'))['version']:
        raise ValueError('Commit matching desktop and server versions before building')
    target = temp/'payload'
    runtime = target/'runtime'
    runtime.mkdir(parents=True)
    native = os.getenv('FOLIO_NATIVE_WINDOWS') == '1'
    server = temp/'ssh-source' if native else target/'server'
    server.mkdir()
    package = runpy.run_path(str(source/'scripts/package_release.py'))
    package['validate_release_files'](source)
    for name in package['FILES']:
        (server/name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source/name, server/name)
    for name in package['DIRECTORIES']:
        package['validate_release_directory'](source/name)
        shutil.copytree(source/name, server/name)

    def mode(member):
        member.mode = 0o755 if member.isdir() or member.name.partition('/')[2] in executable or member.name.endswith('.sh') else 0o644
        return member

    with tarfile.open(target/'agents-server.tar.gz', 'w:gz') as archive:
        archive.add(server, arcname='agents-server-'+version, filter=mode)

    if native:
        # Keep the SSH installer archive above for existing remote hosts.
        # Local development uses the same Rust binary as the route audit.
        subprocess.run(['cargo', 'build', '--locked', '--release', '-p', 'agentsdock-server', '--bin', 'agentsd',
                        '--features', 'interactive-shares,team-member',
                        '--target-dir', str(temp/'cargo-target')], cwd=source/'rust', check=True)
        shutil.copy2(temp/'cargo-target/release/agentsd.exe', target)
        subprocess.run([str(target/'agentsd.exe'), '--help'], check=True)
        (target/'rust-preview.json').write_text('{}', encoding='utf8')
    else:
        archive = os.getenv('FOLIO_EMBED_ZIP')
        if not archive:
            archive = temp/'python.zip'
            urllib.request.urlretrieve(PYTHON, archive)
        if hashlib.sha256(Path(archive).read_bytes()).hexdigest() != SHA256:
            raise ValueError('Python archive hash mismatch')
        with zipfile.ZipFile(archive) as zip_file:
            zip_file.extractall(runtime)
        subprocess.run(['rustc', '--edition=2024', '-O', str(source/'rust/windows_codex.rs'),
                        '-o', str(runtime/'folio-codex-path.exe')], check=True)
        subprocess.run(['cargo', 'build', '--locked', '--release', '--bin', 'folio-side-chat',
                        '--target-dir', str(temp/'cargo-target')], cwd=source/'rust', check=True)
        shutil.copy2(temp/'cargo-target/release/folio-side-chat.exe', runtime)
        (runtime/'python312._pth').write_text('python312.zip\n.\npackages\n../server\n')
        packages = tomllib.loads((source/'uv.lock').read_text('utf8'))['package']
        versions = {p['name']: p['version'] for p in packages}
        names = 'fastapi uvicorn websockets cryptography croniter httpx python-dateutil python-multipart tzdata pydantic'.split()
        subprocess.run([sys.executable, '-m', 'pip', 'install', '--only-binary=:all:', '--no-compile',
                        '--python-version=3.12', '--platform=win_amd64', '--target', str(runtime/'packages'),
                        'pywinpty==2.0.15', *[name+'=='+versions[name] for name in names]], check=True)
        subprocess.run([str(runtime/'python.exe'), '-B', '-c', 'from winpty import PTY, Backend'], check=True)
        # Exercise imports from the exact release file list before packaging.
        subprocess.run([str(runtime/'python.exe'), '-X', 'utf8', '-B', str(server/'agent_server.py'), '--help'],
                       env={**os.environ, 'AGENTSDOCK_STATE_DIR': str(temp/'check-state'),
                            'AGENTS_SERVER_CONFIG_DIR': str(temp/'check-config')}, check=True)
    tools = temp / 'language-tools'
    shutil.copytree(ROOT/'scripts/windows-language-tools', tools)
    subprocess.run([shutil.which('pnpm.cmd') or 'pnpm', 'install', '--ignore-workspace',
                    '--frozen-lockfile', '--ignore-scripts', '--node-linker=hoisted'], cwd=tools, check=True)
    shutil.copytree(tools/'node_modules', runtime/'language-tools/node_modules',
                    ignore=shutil.ignore_patterns('.pnpm*', '.bin', '.modules.yaml', '.package-map.json'))
    if DEST.exists():
        if DEST.is_symlink() or DEST.resolve() != DEST:
            raise ValueError('Unexpected staging path')
        shutil.rmtree(DEST)
    shutil.copytree(target, DEST)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as folder:
        stage(Path(folder))
