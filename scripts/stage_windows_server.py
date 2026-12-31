"""Stage the Rust Windows server and bundled language tools."""
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
DEST = ROOT / 'electron/build/folio-server'


def stage(temp):
    target = temp / 'payload'
    runtime = target / 'runtime'
    runtime.mkdir(parents=True)
    subprocess.run(['cargo', 'build', '--locked', '--release', '-p', 'agentsdock-server', '--bin', 'agentsd',
                    '--features', 'interactive-shares,team-member',
                    '--target-dir', str(temp/'cargo-target')], cwd=ROOT/'server/rust', check=True)
    shutil.copy2(temp/'cargo-target/release/agentsd.exe', target)
    subprocess.run([str(target/'agentsd.exe'), '--help'], check=True)
    (target/'rust-preview.json').write_text('{}', encoding='utf8')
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
