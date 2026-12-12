"""Actual isolated Codex turn stays owned during Rust settings replace/Forget.

Uses deterministic loopback model stubs, not live-model or desktop acceptance.
"""
import argparse
import asyncio
import json
import os
from pathlib import Path
import tempfile
import threading

import codex_provider as provider
from server.tests.manual_native_codex_transport import Driver
from server.tests.manual_native_codex_forks import fixture_config
from server.tests.native_responses_fixture import ResponsesFixture, KEY, REPLY


async def exercise(options):
    os.umask(0o077)
    gate = threading.Event()
    with tempfile.TemporaryDirectory(prefix='native-settings-live-owner-') as directory, ResponsesFixture(gate=gate) as old_model, ResponsesFixture(key='replacement-native-synthetic-key') as new_model:
        root = Path(directory)
        home = root / 'home'
        native_home = home / '.codex'
        native_home.mkdir(parents=True)
        (native_home / 'config.toml').write_text(fixture_config(new_model.url))
        auth = native_home / 'auth.json'
        auth.write_text(json.dumps({'auth_mode': 'apikey', 'OPENAI_API_KEY': 'synthetic-normal-login-key'}))
        original_auth = auth.read_bytes()
        state = root / 'state'
        old = {'base_url': old_model.url, 'api_key': KEY, 'model': 'gpt-5.5'}
        new = {'base_url': new_model.url, 'api_key': 'replacement-native-synthetic-key', 'model': 'gpt-5.5'}
        writer = await asyncio.create_subprocess_exec(str(options.credentials_driver), stdin=asyncio.subprocess.PIPE,
                                                     stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
                                                     env={'PATH': '/nonexistent'})
        output, _ = await writer.communicate((json.dumps({'state': str(state), 'operations': [{'op': 'save', 'selection': old}]}) + '\n').encode())
        assert writer.returncode == 0
        revision = json.loads(output)[0]['result']
        env = {'HOME': str(home), 'CODEX_HOME': str(native_home), 'PATH': '/usr/bin:/bin',
               'NATIVE_FIXTURE_KEY': new['api_key'], 'OPENAI_API_KEY': 'unrelated-normal-key',
               'XDG_CONFIG_HOME': str(root / 'config'), 'XDG_CACHE_HOME': str(root / 'cache')}
        client = await Driver.start(options.driver, options.codex, root, env,
                                    options={'state_dir': str(state), 'credentials': True,
                                             'binding': {'binding': provider.binding(old), 'credential_id': revision}})

        async def op(**request):
            receipt = await client.op(request)
            assert 'result' in receipt, (request['op'], receipt.get('status'), receipt.get('error'))
            return receipt['result']

        try:
            parent = await op(op='start', params={'cwd': str(root), 'ephemeral': False,
                                                 'approvalPolicy': 'never', 'sandbox': 'read-only'})
            await op(op='save', row={'id': 'owner', 'backend': 'codex', 'session_id': parent,
                                    'codex_provider': 'custom', 'codex_provider_binding': provider.legacy_binding(old),
                                    'model': 'gpt-5.5', 'effort': 'low'})
            for selected in (new, None):
                gate.clear()
                old_model.entered.clear()
                await op(op='turn_start', thread=parent,
                         input=[{'type': 'text', 'text': 'Return the deterministic fixture reply.'}])
                assert await asyncio.to_thread(old_model.entered.wait, 10), 'native SDK did not reach the owned model stub'
                try:
                    change = await op(op='settings_change', selection=selected)
                    row = (await op(op='sessions'))['owner']
                    assert row['session_id'] == parent
                    assert row['codex_provider_revision'] == revision
                    assert row['codex_provider_binding'] == provider.binding(old)
                    assert row['_codex_provider_pending']['codex_provider_revision'] == change['credential_id']
                    assert row['_codex_provider_pending']['_codex_provider_removed'] is (selected is None)
                    store = provider.ProviderStore(state / 'admin/codex-provider')
                    assert store.thread_binding(parent)['credential_id'] == revision
                    assert not (state / 'admin/provider-change-transaction.json').exists()
                finally:
                    gate.set()
                result = await op(op='turn_finish', thread=parent)
                assert result['events'][-1]['params']['turn']['status'] == 'completed'
                assert REPLY in json.dumps(result)
                assert new_model.requests == [], 'in-flight owner leaked to replacement credentials'
            assert len(old_model.requests) == 2
            assert auth.read_bytes() == original_auth
            print(json.dumps({'surface': 'actual isolated native Codex + Rust session/settings coordination + gated model stubs',
                              'replace_during_active_turn_completed_on_original_endpoint_and_key': True,
                              'forget_during_active_turn_completed_on_original_endpoint_and_key': True,
                              'live_owner_pinned_and_pending_durable': True,
                              'replacement_received_no_model_requests': True,
                              'synthetic_normal_auth_unchanged': True,
                              'sdk_idle_handoff_live_model_and_desktop_acceptance': False}))
        finally:
            gate.set()
            await client.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver', type=Path, required=True)
    parser.add_argument('--credentials-driver', type=Path, required=True)
    parser.add_argument('--codex', type=Path, required=True)
    asyncio.run(exercise(parser.parse_args()))
