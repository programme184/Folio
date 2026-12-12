"""Actual isolated SDK probe -> native private capability evidence -> restart.

Deterministic model peers verify the SDK/storage boundary, not live-model output
or the application's public transport/settings picker.
"""
import argparse
import asyncio
import json
import os
from pathlib import Path
import tempfile

import codex_provider as provider
from server.tests.native_responses_fixture import ResponsesFixture, KEY
from server.tests.native_probe_responses_fixture import ProbeScenario


async def run(driver, state, operations):
    process = await asyncio.create_subprocess_exec(str(driver), stdin=asyncio.subprocess.PIPE,
                                                   stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
                                                   env={'PATH': '/nonexistent'})
    output, errors = await process.communicate((json.dumps({'state': str(state), 'operations': operations}) + '\n').encode())
    assert process.returncode == 0, errors.decode()
    assert KEY not in output.decode() + errors.decode()
    return json.loads(output)


async def exercise(options):
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix='native-capability-sdk-') as directory, ResponsesFixture(responder=ProbeScenario(),
            catalog={'data': [{'id': 'gpt-5.5', 'display_name': 'Model', 'type': 'chat', 'reasoning_efforts': ['low', 'high']}]}) as model:
        root = Path(directory)
        state = root / 'state'
        state.mkdir(mode=0o700)
        (state / '.native-capabilities-fixture').touch(mode=0o600)
        selected = {'base_url': model.url, 'api_key': KEY, 'model': 'gpt-5.5'}
        store = provider.ProviderStore(state / 'admin/codex-provider')
        store.save(selected)
        revision = store.revision()
        workspace = root / 'probe'
        workspace.mkdir(mode=0o700)
        home = root / 'home'
        home.mkdir(mode=0o700)
        before = {path.name: path.read_bytes() for path in store.root.glob('credential-*.json')}
        operations = [{'op': 'discover', 'selection': selected},
                      {'op': 'probe', 'selection': selected, 'workspace': str(workspace), 'executable': str(options.codex),
                       'environment': {'HOME': str(home), 'PATH': '/usr/bin:/bin'}},
                      {'op': 'cached'}, {'op': 'restart'}, {'op': 'cached'},
                      {'op': 'options', 'requested_model': 'gpt-5.5', 'effort': 'high'}]
        receipts = await run(options.driver, state, operations)
        assert all('result' in result for result in receipts), receipts
        assert receipts[1]['result']['status'] == 'ready' and receipts[1]['result']['reasoning_summary_supported'] is True
        before_restart = receipts[2]['result']['model_capabilities']['gpt-5.5']
        after_restart = receipts[4]['result']['model_capabilities']['gpt-5.5']
        assert before_restart['compatibility'] == 'verified' and before_restart['reasoning_summary_supported'] is True
        assert after_restart['compatibility'] == 'unverified' and after_restart['reasoning_summary_supported'] is True
        assert receipts[-1]['result'] == {'effort': 'high', 'summary': 'auto'}
        # A true process restart also reloads choices/efforts and summary, while
        # the transient basic compatibility observation remains unverified.
        restarted = await run(options.driver, state, [{'op': 'cached'}])
        assert restarted[0]['result'] == receipts[4]['result']
        legacy = provider.ProviderStore(store.root).cached_catalog()
        assert legacy['model_capabilities']['gpt-5.5'] == after_restart
        assert legacy['models'] == receipts[4]['result']['models']
        summary = store.root / f'summary-capabilities-{revision}.json'
        assert summary.stat().st_mode & 0o777 == 0o600
        assert 'api_key' not in json.loads(summary.read_text())
        assert {path.name: path.read_bytes() for path in store.root.glob('credential-*.json')} == before
        assert len(model.requests) == 5
        assert model.catalog_requests == [True]
        print(json.dumps({'surface': 'actual isolated Codex + native probe and private capability storage',
                          'summary_observation_and_model_choices_reload_after_process_restart': True,
                          'basic_compatibility_does_not_persist': True,
                          'legacy_python_reader_accepts_native_cache_records': True,
                          'runtime_effort_requires_discovered_choices_and_summary_requires_evidence': True,
                          'credential_bytes_unchanged': True,
                          'live_model_public_api_or_picker_ui_acceptance': False}))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver', type=Path, required=True)
    parser.add_argument('--codex', type=Path, required=True)
    asyncio.run(exercise(parser.parse_args()))
