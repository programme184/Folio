"""Joined Rust idle handoff through real native SDK generations and store scopes.

All models/keys/state are disposable fixtures. This is not UI/live content parity.
"""
import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import tempfile
import threading

import codex_provider as provider
from server.tests.manual_native_codex_transport import Driver
from server.tests.native_responses_fixture import ResponsesFixture
from server.tests.native_probe_responses_fixture import frames, message


async def exercise(options):
    os.umask(0o077)
    entered, gate = threading.Event(), threading.Event()
    def old_response(request, number):
        if number == 2:
            entered.set()
            assert gate.wait(15), 'unrelated fixture turn was not released'
        return frames(number, [message(number, 'Original isolated endpoint reply.')])
    with tempfile.TemporaryDirectory(prefix='native-idle-sdk-') as directory, ResponsesFixture(key='old-idle-fixture-key', responder=old_response) as old, ResponsesFixture(key='new-idle-fixture-key') as new:
        root = Path(directory); home = root / 'home'; codex_home = home / '.codex'
        codex_home.mkdir(parents=True)
        (codex_home / 'config.toml').write_text('cli_auth_credentials_store="ephemeral"\nmodel="gpt-5.5"\nmodel_reasoning_effort="low"\nmodel_reasoning_summary="none"\n[analytics]\nenabled=false\n[features]\ngoals=true\n')
        state = root / 'application-state'; state.mkdir(mode=0o700)
        (state / '.native-writers-fixture').touch(mode=0o600)
        (state / 'sessions.json').write_text('{}')
        private = provider.ProviderStore(state / 'admin/codex-provider')
        private.save({'base_url': old.url, 'api_key': 'old-idle-fixture-key', 'model': 'gpt-5.5'})
        before = private.selection(include_key=True, include_revision=True)
        private.save({'base_url': new.url, 'api_key': 'new-idle-fixture-key', 'model': 'gpt-5.5'})
        after = private.registration()
        env = {'HOME': str(home), 'CODEX_HOME': str(codex_home), 'PATH': '/usr/bin:/bin',
               'XDG_CONFIG_HOME': str(root / 'config'), 'XDG_CACHE_HOME': str(root / 'cache')}
        if options.forget:
            env['AGENTSDOCK_UNUSED_FIXTURE_NO_KEY'] = 'non-routable-fixture-only'
        client = await Driver.start(options.driver, options.codex, root, env, options={
            'args': (['-c', 'model_providers.agentsdock_custom={name="Non-routable historical fixture",wire_api="responses",env_key="AGENTSDOCK_UNUSED_FIXTURE_NO_KEY",requires_openai_auth=false}'] if options.forget else []),
            'managed': True, 'scope': {'binding': provider.binding(before), 'credential_id': before['credential_id']},
            'state': str(state), 'rollout_root': str(codex_home / 'sessions'), 'archived_rollout_root': str(codex_home / 'archived_sessions'), 'timeout_ms': 10000})
        async def completed(thread, old_generation=False):
            while True:
                event = (await client.op({'op': 'old_event' if old_generation else 'event'}))['result']
                if event['method'] == 'turn/completed' and event['params']['threadId'] == thread:
                    assert event['params']['turn']['status'] == 'completed'
                    return
        try:
            thread = (await client.request('thread/start', {'cwd': str(root), 'approvalPolicy': 'never', 'sandbox': 'read-only', 'ephemeral': False}))['thread']['id']
            selection = {'codex_provider': 'custom', 'codex_provider_revision': before['credential_id'],
                         'codex_provider_binding': (hashlib.sha256(json.dumps([old.url, 'gpt-5.5'], separators=(',', ':')).encode()).hexdigest() if options.legacy else provider.binding(before)), 'model': 'gpt-5.5'}
            row = {'id': 'chat', 'backend': 'codex', 'session_id': thread, 'title': 'Retain native chat', **selection,
                   '_codex_provider_pending': {**selection, 'codex_provider_revision': after['credential_id'], 'codex_provider_binding': provider.binding(after)}}
            await client.op({'op': 'seed', 'row': row}); await client.op({'op': 'bind_created', 'thread': thread, 'scope': {'binding': selection['codex_provider_binding'], 'credential_id': before['credential_id']}})
            await client.request('turn/start', {'threadId': thread, 'input': [{'type': 'text', 'text': 'Complete the disposable parent fixture.'}]})
            await completed(thread)
            await client.request('thread/goal/set', {'threadId': thread, 'objective': 'Preserve a paused native goal', 'status': 'paused'})
            path = Path((await client.request('thread/read', {'threadId': thread, 'includeTurns': True}))['thread']['path'])
            original_history = hashlib.sha256(path.read_bytes()).digest()
            other = (await client.request('thread/start', {'cwd': str(root), 'approvalPolicy': 'never', 'sandbox': 'read-only', 'ephemeral': True}))['thread']['id']
            await client.op({'op': 'seed', 'row': {'id': 'other', 'backend': 'codex', 'session_id': other, **selection}})
            await client.request('turn/start', {'threadId': other, 'input': [{'type': 'text', 'text': 'Keep this unrelated fixture turn pending.'}]})
            assert await asyncio.to_thread(entered.wait, 3), 'unrelated native model work was not observed'
            # This is the actual joined application coordinator, including live
            # native workload, goal and terminal proofs, not hand-driven archive.
            if options.forget or options.revoke_old:
                await client.op({'op': 'forget'})
                assert (await client.op({'op': 'old_revoked'}))['result'] is True
            if options.revoke_old:
                receipt = await client.op({'op': 'save_fixture_selection', 'selection': {'base_url': new.url, 'api_key': 'new-idle-fixture-key', 'model': 'gpt-5.5'}})
                after['credential_id'] = receipt['result']['credential_id']
                assert (await client.op({'op': 'old_revoked'}))['result'] is True
            result = await client.op({'op': 'handoff'})
            if options.forget:
                assert result.get('result') == {'applied': False, 'reason': 'native_provider_change_unsupported'}, result
                persisted = (await client.op({'op': 'sessions'}))['result']['chat']
                assert persisted['_codex_provider_pending']['_codex_provider_removed'] is True
                assert persisted['codex_provider_revision'] == before['credential_id']
                assert hashlib.sha256(path.read_bytes()).digest() == original_history
                assert (await client.request('thread/goal/get', {'threadId': thread}))['goal']['status'] == 'paused'
                # Independently reproduce the pinned SDK's explicit provider-ID
                # rejection with an inert historical definition. It has no old
                # credentials and is never used for inference or as a bridge.
                await client.op({'op': 'replace_generation', 'scope': {'binding': None, 'credential_id': None}, 'thread': thread})
                refusal = await client.op({'op': 'probe_provider_change', 'saved': provider.PROVIDER_ID,
                    'params': {'threadId': thread, 'cwd': str(root), 'excludeTurns': True, 'modelProvider': 'openai'}})
                assert refusal['result']['refused'] is True, refusal
                gate.set(); await completed(other, old_generation=True)
                assert len(old.requests) == 2 and len(new.requests) == 0
                print(json.dumps({'surface': 'actual isolated SDK and native idle coordinator',
                    'forget_preserved_pending_original_binding_history_and_paused_goal': True,
                    'unrelated_native_work_finished_after_key_revocation': True,
                    'cross_provider_id_continuation_accepted': False,
                    'reason': 'native_provider_change_unsupported'}))
                return
            assert result.get('result') == {'applied': True, 'id': 'chat'}, result
            persisted = (await client.op({'op': 'sessions'}))['result']['chat']
            assert persisted['codex_provider_revision'] == (None if options.forget else after['credential_id'])
            assert '_codex_provider_pending' not in persisted
            assert hashlib.sha256(path.read_bytes()).digest() == original_history
            assert (await client.op({'op': 'borrow', 'id': 'chat'})).get('error', {}).get('status') == 409
            assert 'result' in await client.op({'op': 'borrow', 'id': 'other'})
            await client.op({'op': 'unborrow'})
            await client.op({'op': 'replace_generation', 'thread': thread})
            await client.request('thread/resume', {'threadId': thread, 'cwd': str(root), 'excludeTurns': True, 'modelProvider': provider.PROVIDER_ID})
            assert (await client.request('thread/goal/get', {'threadId': thread}))['goal']['status'] == 'paused'
            await client.request('turn/start', {'threadId': thread, 'input': [{'type': 'text', 'text': 'Continue the original native context on the replacement endpoint.'}]})
            await completed(thread)
            gate.set(); await completed(other, old_generation=True)
            assert len(old.requests) == 2 and len(new.requests) == 1
            private.require_thread(thread, private.for_session(persisted))
            print(json.dumps({'surface': 'Rust idle coordinator, private store and actual isolated SDK generations',
                'old_archived_credentials_selected_without_current_substitution': True,
                'joined_idle_metadata_writer_restore_and_binding_commit': True,
                'forget_to_normal_without_reopening_revoked_old_key': options.forget,
                'legacy_row_and_ledger_binding_with_canonical_generation': options.legacy,
                'old_key_revoked_but_live_generation_released_without_reopening_it': options.revoke_old,
                'history_bytes_and_paused_goal_retained': True, 'replacement_scope_resolved_by_rust': True,
                'unrelated_busy_turn_completed_on_original_generation_and_endpoint': True,
                'public_ui_live_content_and_complete_manager_supervision_accepted': False}))
        finally:
            gate.set(); await client.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver', type=Path, required=True)
    parser.add_argument('--codex', type=Path, required=True)
    parser.add_argument('--forget', action='store_true')
    parser.add_argument('--legacy', action='store_true')
    parser.add_argument('--revoke-old', action='store_true')
    asyncio.run(exercise(parser.parse_args()))
