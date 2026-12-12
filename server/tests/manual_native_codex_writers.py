"""Actual SDK descendant archive/restoration through the Rust application service.

Only disposable native agents and deterministic loopback models are exercised.
This is not public app/UI acceptance, live content parity or idle admission.
"""
import argparse
import asyncio
import hashlib
import json
import os
import signal
from pathlib import Path
import tempfile

from server.tests.manual_native_codex_transport import Driver
from server.tests.manual_native_codex_forks import fixture_config
from server.tests.native_responses_fixture import ResponsesFixture, KEY
from server.tests.native_probe_responses_fixture import frames, message


async def exercise(options):
    os.umask(0o077)
    spawned = False
    searched = False
    def respond(request, number):
        nonlocal spawned, searched
        if not spawned:
            if not searched:
                searched = True
                return frames(number, [{'id': 'tsc_child', 'type': 'tool_search_call', 'call_id': 'search_child',
                    'execution': 'client', 'arguments': {'query': 'spawn_agent', 'limit': 1}, 'status': 'completed'}])
            assert 'spawn_agent' in json.dumps(request.get('tools')), 'native deferred subagent tool was not discovered'
            spawned = True
            return frames(number, [{'id': f'fc_native_child_{index}', 'type': 'function_call', 'call_id': f'call_native_child_{index}',
                'name': 'spawn_agent', 'namespace': 'multi_agent_v1', 'arguments': json.dumps({'message': 'Reply with the deterministic fixture message.',
                    'agent_type': 'default', 'fork_context': False}), 'status': 'completed'} for index in range(2)])
        return frames(number, [message(number, 'Disposable native descendant fixture complete.')])

    with tempfile.TemporaryDirectory(prefix='native-writers-sdk-') as directory, ResponsesFixture(responder=respond) as peer:
        root = Path(directory)
        home = root / 'home'
        codex_home = home / '.codex'
        codex_home.mkdir(parents=True)
        (codex_home / 'config.toml').write_text(fixture_config(peer.url).replace('goals=true', 'goals=true\nmulti_agent=true'))
        state = root / 'application-state'
        state.mkdir(mode=0o700)
        (state / '.native-writers-fixture').touch(mode=0o600)
        (state / 'sessions.json').write_text('{}')
        env = {'HOME': str(home), 'CODEX_HOME': str(codex_home), 'PATH': '/usr/bin:/bin', 'NATIVE_FIXTURE_KEY': KEY,
               'XDG_CONFIG_HOME': str(root / 'config'), 'XDG_CACHE_HOME': str(root / 'cache')}
        setup = {'state': str(state), 'rollout_root': str(codex_home / 'sessions'),
                 'archived_rollout_root': str(codex_home / 'archived_sessions'), 'timeout_ms': 15000}
        client = await Driver.start(options.driver, options.codex, root, env,
            options={**setup, **({'pause': options.crash_stage} if options.crash_stage else {})})
        try:
            thread = (await client.request('thread/start', {'cwd': str(root), 'approvalPolicy': 'never', 'sandbox': 'read-only', 'ephemeral': False}))['thread']['id']
            await client.request('turn/start', {'threadId': thread, 'input': [{'type': 'text', 'text': 'Create the two disposable native children for this integration fixture.'}]})
            completed = set()
            while thread not in completed or len(completed) < 3:
                event = (await client.op({'op': 'event'}))['result']
                if event['method'] == 'turn/completed':
                    assert event['params']['turn']['status'] == 'completed'
                    completed.add(event['params']['threadId'])
            children = (await client.request('thread/list', {'ancestorThreadId': thread, 'limit': 100, 'useStateDbOnly': True,
                'sourceKinds': ['subAgent', 'subAgentReview', 'subAgentCompact', 'subAgentThreadSpawn', 'subAgentOther']}))['data']
            assert len(children) == 2 and all(c['id'] in completed for c in children), 'actual native descendant relationship missing'
            child = children[0]['id']
            archived_child = children[1]['id']
            await client.request('thread/archive', {'threadId': archived_child})
            prearchived = (await client.request('thread/read', {'threadId': archived_child, 'includeTurns': True}))['thread']
            prearchived_path = Path(prearchived['path'])
            assert 'archived_sessions' in prearchived_path.parts
            prearchived_hash = hashlib.sha256(prearchived_path.read_bytes()).digest()
            await client.request('thread/goal/set', {'threadId': thread, 'objective': 'Preserve this paused fixture goal', 'status': 'paused'})
            paths = {}
            for native in (thread, child):
                metadata = (await client.request('thread/read', {'threadId': native, 'includeTurns': True}))['thread']
                path = Path(metadata['path'])
                paths[native] = hashlib.sha256(path.read_bytes()).digest()
            await client.op({'op': 'seed', 'row': {'id': 'chat', 'backend': 'codex', 'session_id': thread, 'title': 'Retain title',
                '_codex_provider_pending': {'model': 'replacement'}, 'codex_goal': {'status': 'paused'}}})
            await client.request('thread/unsubscribe', {'threadId': thread})
            def process_identity(pid):
                try:
                    fields = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
                    return None if fields[0] == 'Z' else fields[19]
                except (OSError, IndexError): return None
            retired = False
            if options.crash_stage:
                pids = Path(f'/proc/{client.process.pid}/task/{client.process.pid}/children').read_text().split()
                assert len(pids) == 1, 'isolated SDK process identity is ambiguous'
                sdk_pid = int(pids[0]); sdk_identity = process_identity(sdk_pid)
                assert sdk_identity is not None
            receipt = await client.op({'op': 'release', 'owned': [thread]})
            if options.crash_stage:
                assert receipt == {'stage': options.crash_stage, 'thread': thread}, receipt
                pending = json.loads((state / 'sessions.json').read_text())['chat']
                assert pending['_codex_provider_restore_tree']['parent'] == thread
                assert pending['_codex_provider_unarchive_pending']
                client.process.kill(); await client.close()
                # Retirement is explicit test orchestration, not a claim that
                # the application supervisor already handles host death.
                for _ in range(100):
                    if process_identity(sdk_pid) != sdk_identity: break
                    await asyncio.sleep(.01)
                if process_identity(sdk_pid) == sdk_identity:
                    assert os.getpgid(sdk_pid) == sdk_pid, 'fixture SDK has no private process group'
                    os.killpg(sdk_pid, signal.SIGKILL)
                for _ in range(100):
                    if process_identity(sdk_pid) != sdk_identity: break
                    await asyncio.sleep(.01)
                else: raise AssertionError('old isolated SDK generation was not retired')
                retired = True
                client = await Driver.start(options.driver, options.codex, root, env, options=setup)
                receipt = await client.op({'op': 'release'})
            assert receipt.get('result') == {'released': True, 'restored': 2}, receipt
            post = (await client.request('thread/read', {'threadId': archived_child, 'includeTurns': True}))['thread']
            assert 'archived_sessions' in Path(post['path']).parts, 'native parent unarchive restored an originally archived descendant'
            assert hashlib.sha256(Path(post['path']).read_bytes()).digest() == prearchived_hash
            persisted = (await client.op({'op': 'sessions'}))['result']['chat']
            assert '_codex_provider_unarchive_pending' not in persisted and persisted['title'] == 'Retain title'
            loaded = (await client.request('thread/loaded/list', {'limit': 100}))['data']
            assert thread not in loaded and child not in loaded
            for native in (thread, child):
                metadata = (await client.request('thread/read', {'threadId': native, 'includeTurns': True}))['thread']
                path = Path(metadata['path'])
                assert 'archived_sessions' not in path.parts and path.is_relative_to(codex_home / 'sessions')
                assert hashlib.sha256(path.read_bytes()).digest() == paths[native]
            assert (await client.request('thread/goal/get', {'threadId': thread}))['goal']['status'] == 'paused'
            # Repeat the owned service after a fresh resume; restoration is not
            # dependent on its first-generation in-memory receipt.
            await client.request('thread/resume', {'threadId': thread, 'cwd': str(root), 'excludeTurns': True})
            receipt = await client.op({'op': 'release', 'owned': [thread]})
            assert receipt.get('result') == {'released': True, 'restored': 2}, receipt
            print(json.dumps({'surface': 'actual isolated native SDK and Rust writer application service',
                'sdk_descendant_completed': True, 'parent_and_child_rollout_bytes_retained': True,
                'paused_goal_retained': True, 'writer_loaded_state_released': True, 'second_use': True,
                'previously_archived_descendant_left_archived': True,
                'forced_host_exit_stage': options.crash_stage, 'old_sdk_retirement_verified_before_recovery': retired,
                'application_ui_live_content_and_automatic_idle_admission_accepted': False}))
        finally:
            await client.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver', type=Path, required=True)
    parser.add_argument('--codex', type=Path, required=True)
    parser.add_argument('--crash-stage', choices=['Prepared', 'Archived', 'Restored'])
    asyncio.run(exercise(parser.parse_args()))
