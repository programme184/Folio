"""Native-ID-preserving cross-kind handoff; isolated SDK and loopback models.

This does not accept live-provider/native UI parity or full manager assembly.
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
    def source_response(request, number):
        if number == 1:
            return frames(number, [{'id':'fc_route_plan','type':'function_call','call_id':'call_route_plan','name':'update_plan',
                'arguments':json.dumps({'plan':[{'step':'Retain TOOL_CONTEXT_75','status':'completed'}]}),'status':'completed'}])
        if number == 3:
            entered.set()
            assert gate.wait(25), 'unrelated source turn was not released'
        return frames(number, [message(number, 'Original native route response.')])
    from_normal = options.direction == 'normal-to-custom'
    held = options.scenario in ('cancel', 'pending-change', 'credential-change')
    with tempfile.TemporaryDirectory(prefix='native-preserved-routes-') as directory, ResponsesFixture(key='source-route-key', responder=source_response) as source, ResponsesFixture(key='target-route-key') as target:
        root = Path(directory); home = root / 'home'; codex_home = home / '.codex'
        codex_home.mkdir(parents=True)
        normal_url = source.url if from_normal else target.url
        normal_key = 'source-route-key' if from_normal else 'target-route-key'
        config = codex_home / 'config.toml'
        config.write_text('cli_auth_credentials_store="file"\nmodel="gpt-5.5"\nmodel_reasoning_effort="low"\nmodel_reasoning_summary="none"\nopenai_base_url=' + json.dumps(normal_url) + '\n[tools.update_plan]\nenabled=true\n[analytics]\nenabled=false\n[features]\ngoals=true\n[shell_environment_policy]\nexclude=["KEEP_NATIVE_SENTINEL"]\n')
        if options.scenario == 'alias-conflict':
            with config.open('a') as stream:
                stream.write('[model_providers.agentsdock_custom]\nname="Foreign saved definition"\nwire_api="responses"\nrequires_openai_auth=true\n')
        auth = codex_home / 'auth.json'
        auth.write_text(json.dumps({'auth_mode': 'apikey', 'OPENAI_API_KEY': normal_key}))
        protected = {p: p.read_bytes() for p in (config, auth)}
        state = root / 'application-state'; state.mkdir(mode=0o700)
        (state / '.native-writers-fixture').touch(mode=0o600); (state / 'sessions.json').write_text('{}')
        private = provider.ProviderStore(state / 'admin/codex-provider')
        if not from_normal:
            private.save({'base_url': source.url, 'api_key': 'source-route-key', 'model': 'gpt-5.5'})
            old = private.selection(include_revision=True)
        else:
            old = None
        private.save({'base_url': target.url, 'api_key': 'target-route-key', 'model': 'gpt-5.5'})
        current = private.registration()
        original_scope = {'binding': provider.binding(old) if old else None, 'credential_id': old['credential_id'] if old else None}
        env = {'HOME': str(home), 'CODEX_HOME': str(codex_home), 'PATH': '/usr/bin:/bin',
               'OPENAI_ORGANIZATION': 'fixture-native-org', 'OPENAI_PROJECT': 'fixture-native-project',
               'XDG_CONFIG_HOME': str(root / 'config'), 'XDG_CACHE_HOME': str(root / 'cache')}
        setup = {'managed': True, 'hold_candidate': held, 'scope': original_scope, 'state': str(state),
                 'rollout_root': str(codex_home / 'sessions'), 'archived_rollout_root': str(codex_home / 'archived_sessions'), 'timeout_ms': 10000}
        client = await Driver.start(options.driver, options.codex, root, env, options=setup)
        async def complete(thread, *, previous=False):
            while True:
                event = (await client.op({'op': 'old_event' if previous else 'event'}))['result']
                if event['method'] == 'turn/completed' and event['params']['threadId'] == thread:
                    assert event['params']['turn']['status'] == 'completed'
                    return
        try:
            created = await client.request('thread/start', {'cwd': str(root), 'approvalPolicy': 'never', 'sandbox': 'read-only', 'ephemeral': False})
            thread = created['thread']['id']; saved_id = created['thread']['modelProvider']
            assert saved_id == ('openai' if from_normal else provider.PROVIDER_ID)
            active = {'codex_provider': 'default'} if from_normal else {
                'codex_provider': 'custom', 'codex_provider_revision': old['credential_id'], 'codex_provider_binding': provider.binding(old)}
            pending = {'codex_provider': 'custom', 'codex_provider_revision': current['credential_id'],
                       'codex_provider_binding': provider.binding(current), 'model': 'gpt-5.5'}
            row = {'id': 'chat', 'backend': 'codex', 'session_id': thread, 'title': 'Native bridge fixture',
                   'model': 'gpt-5.5', **active, '_codex_provider_pending': pending}
            await client.op({'op': 'seed', 'row': row})
            await client.op({'op': 'bind_created', 'thread': thread})
            await client.request('turn/start', {'threadId': thread, 'input': [{'type': 'text', 'text': 'Preserve ORIGINAL_NATIVE_CONTEXT_TOKEN_75 for the next native turn.'}]})
            await complete(thread)
            await client.request('thread/goal/set', {'threadId': thread, 'objective': 'Keep paused original native goal', 'status': 'paused'})
            history = Path((await client.request('thread/read', {'threadId': thread, 'includeTurns': True}))['thread']['path'])
            before = hashlib.sha256(history.read_bytes()).digest()
            other = (await client.request('thread/start', {'cwd': str(root), 'approvalPolicy': 'never', 'sandbox': 'read-only', 'ephemeral': True}))['thread']['id']
            await client.op({'op': 'seed', 'row': {'id': 'other', 'backend': 'codex', 'session_id': other, **active}})
            await client.request('turn/start', {'threadId': other, 'input': [{'type': 'text', 'text': 'Hold the unrelated original native turn.'}]})
            observed = await asyncio.to_thread(entered.wait, 8)
            if not observed:
                details = {'source_requests': len(source.requests), 'target_requests': len(target.requests),
                           'workload': (await client.op({'op': 'workload'}))['result'], 'events': []}
                for _ in range(20):
                    event = (await client.op({'op': 'event'}))['result']
                    details['events'].append({'method': event['method'], 'turn': event.get('params', {}).get('turn') if event['method'] == 'turn/completed' else None})
                    if event['method'] == 'turn/completed' and event['params']['threadId'] == other: break
                raise AssertionError(details)
            if not from_normal:
                await client.op({'op': 'forget'})
                assert (await client.op({'op': 'old_revoked'}))['result'] is True
                removed = (await client.op({'op':'sessions'}))['result']['chat']
                removed['_codex_provider_pending'] = {'codex_provider':'default','codex_provider_revision':None,
                    'codex_provider_binding':None,'_codex_provider_removed':False,'model':'gpt-5.5'}
                await client.op({'op':'seed','row':removed})
            if held:
                await client.op({'op': 'begin_handoff', 'reconfigure': True})
                await client.op({'op': 'candidate_ready'})
                if options.scenario == 'cancel':
                    await client.op({'op': 'cancel_begun_handoff'})
                elif options.scenario == 'pending-change':
                    changed = (await client.op({'op': 'sessions'}))['result']['chat']
                    changed['_codex_provider_pending'] = {'codex_provider': 'default' if from_normal else 'custom',
                        'codex_provider_revision': None if from_normal else old['credential_id'],
                        'codex_provider_binding': None if from_normal else provider.binding(old), '_codex_provider_removed': False}
                    await client.op({'op': 'seed', 'row': changed})
                else:
                    credential = state / 'admin/codex-provider' / ('credential-' + current['credential_id'] + '.json')
                    record = json.loads(credential.read_bytes())
                    record['api_key'] = 'substituted-synthetic-route-key'
                    credential.write_text(json.dumps(record))
                await client.op({'op': 'release_candidate'})
                receipt = await client.op({'op': 'wait_handoff'})
            else:
                receipt = await client.op({'op': 'handoff', 'reconfigure': True})
            if options.scenario in ('pending-change', 'credential-change', 'alias-conflict'):
                if options.scenario == 'pending-change':
                    assert receipt.get('result') == {'applied': False, 'reason': 'native_target_changed'}, receipt
                else:
                    assert 'error' in receipt, receipt
                persisted = (await client.op({'op': 'sessions'}))['result']['chat']
                assert persisted['session_id'] == thread and persisted['codex_provider'] == active['codex_provider']
                assert '_codex_provider_pending' in persisted
                assert thread in (await client.request('thread/loaded/list', {}))['data']
                assert hashlib.sha256(history.read_bytes()).digest() == before
                assert not (state / 'admin/provider-handoff-transaction.json').exists()
                assert not target.requests
                gate.set(); await complete(other)
                assert all(path.read_bytes() == original for path, original in protected.items())
                print(json.dumps({'surface':'actual native SDK; synthetic model', 'direction': options.direction,
                    'scenario':options.scenario, 'refused_before_native_writer_release':True,
                    'original_thread_history_and_busy_work_preserved':True, 'public_app_and_live_content_accepted':False}))
                return
            assert receipt.get('result') == {'applied': True, 'id': 'chat'}, receipt
            persisted = (await client.op({'op': 'sessions'}))['result']['chat']
            assert '_codex_provider_pending' not in persisted
            assert hashlib.sha256(history.read_bytes()).digest() == before
            if options.scenario == 'cold':
                await client.op({'op': 'discard_prepared_target'})
            await client.op({'op': 'replace_generation', 'thread': thread, 'preserve': options.scenario == 'cold'})
            assert (await client.op({'op': 'preserved_provider'}))['result'] == saved_id
            rejected = await client.op({'op': 'resume_preserved', 'thread': thread,
                'params': {'modelProvider': 'agentsdock_custom' if saved_id == 'openai' else 'openai'}})
            assert rejected.get('error') == {'kind':'Ownership'}, rejected
            resumed = await client.op({'op': 'resume_preserved', 'thread': thread, 'params': {'cwd': str(root)}})
            assert resumed.get('result') == thread, resumed
            metadata = (await client.request('thread/read', {'threadId': thread, 'includeTurns': True}))['thread']
            assert metadata['modelProvider'] == saved_id
            assert (await client.request('thread/goal/get', {'threadId': thread}))['goal']['status'] == 'paused'
            await client.request('turn/start', {'threadId': thread, 'input': [{'type': 'text', 'text': 'Continue the original context after the explicit profile change.'}]})
            await complete(thread)
            assert len(target.requests) == 1
            context = json.dumps(target.requests[0].get('input'))
            assert 'ORIGINAL_NATIVE_CONTEXT_TOKEN_75' in context and 'Original native route response.' in context
            assert 'TOOL_CONTEXT_75' in context and 'Plan updated' in context
            gate.set(); await complete(other, previous=True)
            assert len(source.requests) == 3
            assert all(path.read_bytes() == original for path, original in protected.items())
            private.require_thread(thread, private.for_session(persisted))
            target_headers=target.request_headers[-1]
            assert target_headers['version']=='0.177.1'
            assert target_headers['OpenAI-Organization']==(None if from_normal else 'fixture-native-org')
            assert target_headers['OpenAI-Project']==(None if from_normal else 'fixture-native-project')
            print(json.dumps({'surface': 'actual SDK, native-ID-preserving Rust route and owned handoff',
                'direction': options.direction, 'scenario': options.scenario, 'same_native_thread_and_provider_id': True,
                'original_tool_context_goal_and_history_retained': True,
                'normal_auth_and_config_bytes_unchanged': True,
                'unrelated_original_work_completed': True,
                'old_private_key_revoked_before_normal_handoff': not from_normal,
                'public_app_and_live_content_accepted': False}))
        finally:
            gate.set(); await client.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver', type=Path, required=True)
    parser.add_argument('--codex', type=Path, required=True)
    parser.add_argument('--direction', choices=['normal-to-custom', 'custom-to-normal'], required=True)
    parser.add_argument('--scenario', choices=['success','cancel','pending-change','credential-change','alias-conflict','cold'], default='success')
    asyncio.run(exercise(parser.parse_args()))
