"""Actual isolated CLI offline catalog/protocol comparison; no model request."""
import argparse
import asyncio
import json
import os
from pathlib import Path
import tempfile

import codex_provider as provider
from codex_side_question import _verify_isolated_protocol


async def exercise(options):
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix='native-offline-catalog-') as directory:
        root = Path(directory)
        ambient = root / 'unrelated-home'
        ambient.mkdir(mode=0o700)
        sentinel = ambient / 'auth.json'
        sentinel.write_text('{"synthetic":"unchanged"}')
        original = sentinel.read_bytes()
        environment = {'PATH': '/usr/bin:/bin', 'HOME': str(ambient), 'CODEX_HOME': str(ambient),
                       'OPENAI_API_KEY': 'unrelated-synthetic-secret', 'HTTP_PROXY': 'http://127.0.0.1:9'}
        workspace = root / 'native'
        workspace.mkdir(mode=0o700)
        process = await asyncio.create_subprocess_exec(str(options.driver), stdin=asyncio.subprocess.PIPE,
                                                       stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
                                                       env={'PATH': '/nonexistent'})
        output, errors = await process.communicate((json.dumps({'op': 'offline', 'workspace': str(workspace),
                                                              'executable': str(options.codex), 'environment': environment}) + '\n').encode())
        assert process.returncode == 0, errors.decode()
        result = json.loads(output)['result']
        assert result['protocol_verified']
        legacy = root / 'legacy'
        legacy.mkdir(mode=0o700)
        await _verify_isolated_protocol(str(options.codex), str(legacy), {**environment, 'HOME': str(legacy), 'CODEX_HOME': str(legacy)})
        target = await provider.prepare_native_catalog(str(options.codex), environment, legacy / 'models.json')
        expected = json.loads(Path(target).read_text())
        assert result['catalog'] == expected
        assert (workspace / 'models.json').stat().st_mode & 0o777 == 0o600
        assert sentinel.read_bytes() == original
        assert not any('unrelated-synthetic-secret' in data for data in (output.decode(), errors.decode()))
        print(json.dumps({'surface': 'actual isolated Codex CLI offline metadata; no model request',
                          'protocol_matches_maintained_verifier': True,
                          'complete_corrected_model_catalog_matches': True,
                          'models': len(expected['models']), 'private_catalog_mode': '0600',
                          'synthetic_normal_auth_bytes_unchanged': True,
                          'endpoint_probe_live_model_or_desktop_acceptance': False}))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver', type=Path, required=True)
    parser.add_argument('--codex', type=Path, required=True)
    asyncio.run(exercise(parser.parse_args()))
