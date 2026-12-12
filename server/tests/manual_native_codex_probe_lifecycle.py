"""Actual isolated SDK probe cancellation/deadlines and verified native writes.

All model responses come from owned deterministic loopback peers. This does not
accept live-model content, a public API/desktop journey or upgrade compatibility.
"""
import argparse
import asyncio
import json
import os
from pathlib import Path
import tempfile
import threading

import codex_provider as provider
from server.tests.native_responses_fixture import ResponsesFixture, KEY
from server.tests.native_probe_responses_fixture import ProbeScenario


async def start(driver, request):
    process = await asyncio.create_subprocess_exec(str(driver), stdin=asyncio.subprocess.PIPE,
                                                   stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
                                                   env={'PATH': '/nonexistent'})
    process.stdin.write((json.dumps(request) + '\n').encode())
    await process.stdin.drain()
    return process


async def finish(process):
    output, errors = await process.communicate()
    assert process.returncode == 0, errors.decode()
    assert KEY not in output.decode() + errors.decode()
    return json.loads(output)


async def exercise(options):
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix='native-probe-lifecycle-') as directory:
        root = Path(directory)
        home = root / 'home'
        home.mkdir(mode=0o700)
        environment = {'HOME': str(home), 'PATH': '/usr/bin:/bin'}
        for drop in (False, True):
            gate = threading.Event()
            with ResponsesFixture(gate=gate) as model:
                workspace = root / f'cancel-{drop}'
                workspace.mkdir(mode=0o700)
                process = await start(options.driver, {'executable': str(options.codex), 'workspace': str(workspace),
                    'selection': {'base_url': model.url, 'api_key': KEY, 'model': 'gpt-5.5'},
                    'environment': environment, 'controlled': True, 'drop_caller': drop})
                try:
                    assert await asyncio.to_thread(model.entered.wait, 10), 'native model phase was not observed'
                    process.stdin.write(b'cancel\n'); await process.stdin.drain()
                    assert await finish(process) == {'error': 'Closed'}
                    assert len(model.requests) == 1
                finally:
                    gate.set()
                    if process.returncode is None:
                        process.kill(); await process.communicate()

        gate = threading.Event()
        scenario = ProbeScenario(summary_gate=gate)
        with ResponsesFixture(responder=scenario) as model:
            workspace = root / 'summary-deadline'
            workspace.mkdir(mode=0o700)
            process = await start(options.driver, {'executable': str(options.codex), 'workspace': str(workspace),
                'selection': {'base_url': model.url, 'api_key': KEY, 'model': 'gpt-5.5'}, 'environment': environment,
                'total_ms': 10000, 'summary_ms': 150})
            try:
                assert await asyncio.to_thread(scenario.summary_entered.wait, 10), 'native summary phase was not observed'
                receipt = await finish(process)
                assert receipt['report']['status'] == 'ready'
                assert receipt['report']['summary_check'] == 'inconclusive'
                assert receipt['report']['reasoning_summary_supported'] is None
                assert receipt['verifies_same'] and len(model.requests) == 5
            finally:
                gate.set()
                if process.returncode is None:
                    process.kill(); await process.communicate()

        gate = threading.Event()
        with ResponsesFixture(gate=gate) as model:
            workspace = root / 'overall-deadline'
            workspace.mkdir(mode=0o700)
            process = await start(options.driver, {'executable': str(options.codex), 'workspace': str(workspace),
                'selection': {'base_url': model.url, 'api_key': KEY, 'model': 'gpt-5.5'}, 'environment': environment,
                'total_ms': 2000})
            try:
                assert await asyncio.to_thread(model.entered.wait, 10), 'native model phase was not observed'
                receipt = await finish(process)
                assert receipt['report']['status'] == 'connection_failed'
                assert not receipt['verifies_same'] and len(model.requests) == 1
            finally:
                gate.set()
                if process.returncode is None:
                    process.kill(); await process.communicate()

        for case in ('verified', 'changed_key', 'inconclusive'):
            with ResponsesFixture(responder=ProbeScenario(mode='missing_plan' if case == 'inconclusive' else 'normal')) as model:
                state = root / f'state-{case}'
                state.mkdir(mode=0o700)
                (state / '.native-settings-fixture').touch(mode=0o600)
                store = provider.ProviderStore(state / 'admin/codex-provider')
                old = {'base_url': 'https://old.example.invalid/v1', 'api_key': 'old-synthetic-probe-key', 'model': 'old-model'}
                store.save(old)
                revision = store.revision()
                sessions = {'owner': {'id': 'owner', 'backend': 'codex', 'session_id': 'synthetic-old-thread',
                                     'codex_provider': 'custom', 'model': 'old-model', 'codex_goal': {'status': 'active'}}}
                (state / 'sessions.json').write_text(json.dumps(sessions))
                before = {path.name: path.read_bytes() for path in store.root.iterdir() if path.is_file()}
                workspace = root / f'verify-{case}'
                workspace.mkdir(mode=0o700)
                selected = {'base_url': model.url, 'api_key': KEY, 'model': 'gpt-5.5'}
                request = {'op': 'probe_change', 'state': str(state), 'workspace': str(workspace),
                           'executable': str(options.codex), 'environment': environment, 'selection': selected}
                if case == 'changed_key':
                    request['persist_selection'] = {**selected, 'api_key': 'different-proof-key'}
                process = await start(options.settings_driver, request)
                receipt = await finish(process)
                if case == 'verified':
                    assert receipt['selection']['credential_id'] != revision and not receipt['pending']
                    assert json.loads((store.root / 'settings.json').read_text())['connection_verified'] is True
                    row = receipt['sessions']['owner']
                    assert row['codex_provider_revision'] == revision and row['codex_goal']['status'] == 'active'
                    assert row['_codex_provider_pending']['codex_provider_revision'] == receipt['selection']['credential_id']
                else:
                    assert receipt['error']['status'] == 409
                    assert {path.name: path.read_bytes() for path in store.root.iterdir() if path.is_file()} == before
                    assert json.loads((state / 'sessions.json').read_text()) == sessions
        print(json.dumps({'surface': 'actual isolated Codex + native probe lifecycle + native verified settings writes',
                          'cancel_and_dropped_caller_joined_after_observed_model_request': True,
                          'summary_deadline_retained_basic_verification': True,
                          'overall_deadline_did_not_verify': True,
                          'exact_proof_saved_verified_settings_with_old_owner_pinned': True,
                          'changed_key_and_inconclusive_proof_rejected_without_store_mutation': True,
                          'live_model_content_or_application_ui_acceptance': False}))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver', type=Path, required=True)
    parser.add_argument('--settings-driver', type=Path, required=True)
    parser.add_argument('--codex', type=Path, required=True)
    asyncio.run(exercise(parser.parse_args()))
