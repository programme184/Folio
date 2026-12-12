"""Actual isolated SDK metadata/terminal and native writer transfer primitives.

Model peers are deterministic loopback stubs. This does not accept the pending
application handoff transaction, descendants recovery, UI or live content parity.
"""
import argparse
import asyncio
import hashlib
import json
import os
import shlex
from pathlib import Path
import tempfile
import time
import threading

from server.tests.manual_native_codex_transport import Driver
from server.tests.manual_native_codex_forks import fixture_config
from server.tests.native_responses_fixture import ResponsesFixture, KEY
from server.tests.native_probe_responses_fixture import frames, message


def background_command(request, number, pid_file):
    if number == 1:
        tools = [tool.get('name') or (tool.get('function') or {}).get('name') for tool in request.get('tools', [])]
        assert 'exec_command' in tools, 'installed SDK does not expose unified execution'
        return frames(number, [{'id': 'fc_background', 'type': 'function_call', 'call_id': 'call_background',
                              'name': 'exec_command', 'arguments': json.dumps({'cmd': f'echo $$ > {shlex.quote(str(pid_file))}; exec /bin/sleep 30', 'yield_time_ms': 1000,
                                                                             'max_output_tokens': 32}),
                              'status': 'completed'}])
    return frames(number, [message(number, 'Isolated background terminal check completed.')])


async def exercise(options):
    os.umask(0o077)
    background_pid_file = None
    application_state = None
    native_handoff_driver = getattr(options, 'handoff_driver', None)
    unrelated_entered, unrelated_gate = threading.Event(), threading.Event()
    def respond(request, number):
        if number == 3:
            unrelated_entered.set()
            assert unrelated_gate.wait(15), 'unrelated native turn was not released'
        return background_command(request, number, background_pid_file)
    with tempfile.TemporaryDirectory(prefix='native-inspection-sdk-') as directory, ResponsesFixture(
            responder=respond) as original, ResponsesFixture(key='replacement-inspection-key') as replacement:
        root = Path(directory)
        background_pid_file = root / 'background.pid'
        home = root / 'home'
        codex_home = home / '.codex'
        codex_home.mkdir(parents=True)
        config = codex_home / 'config.toml'
        config.write_text(fixture_config(original.url).replace('native_fixture', 'agentsdock_custom') if native_handoff_driver else fixture_config(original.url))
        env = {'HOME': str(home), 'CODEX_HOME': str(codex_home), 'PATH': '/usr/bin:/bin', 'NATIVE_FIXTURE_KEY': KEY,
               'XDG_CONFIG_HOME': str(root / 'config'), 'XDG_CACHE_HOME': str(root / 'cache')}
        async def start(*, replacing=False):
            setup = {'protected_environment_keys': ['NATIVE_FIXTURE_KEY']}
            environment = env.copy()
            if replacing and native_handoff_driver:
                setup.update(provider_state_dir=str(application_state), provider_thread_id=thread)
                environment.pop('NATIVE_FIXTURE_KEY', None)
            elif replacing:
                setup['args'] = ['-c', 'model_providers.native_fixture.base_url=' + json.dumps(replacement.url)]
            return await Driver.start(options.driver, options.codex, root, environment,
                                      options=setup)
        client = await start()
        owners = [client]
        async def op(**operation):
            result = await client.op(operation)
            assert 'result' in result, f"native operation {operation['op']} failed: {result.get('kind')}"
            return result['result']
        async def turn(thread, text):
            await op(op='begin_turn', thread=thread, input=[{'type': 'text', 'text': text}])
            state = await op(op='accept_turn')
            while True:
                event = (await op(op='turn_next'))['notification']
                if event['method'] == 'turn/completed':
                    assert event['params']['turn']['status'] == 'completed'
                    break
            await op(op='turn_close')
            return state['initial_turn_id']
        thread = None
        try:
            thread = await op(op='thread_start', params={'cwd': str(root), 'approvalPolicy': 'never',
                                                       'sandbox': 'danger-full-access', 'ephemeral': False})
            first_turn = await turn(thread, 'Run the one isolated bounded sleep check, then reply.')
            assert thread in await op(op='loaded_list')
            terminals = await op(op='background_terminals', thread=thread, page_size=1)
            assert terminals, 'actual SDK did not retain the bounded background command'
            def identity(pid):
                try:
                    fields = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
                    return None if fields[0] == 'Z' else fields[19]
                except (OSError, IndexError):
                    return None
            processes = {row['osPid']: identity(row['osPid']) for row in terminals
                         if type(row.get('osPid')) is int and Path('/proc').is_dir()}
            processes = {pid: start for pid, start in processes.items() if start is not None}
            if Path('/proc').is_dir():
                pid = int(background_pid_file.read_text().strip())
                start_identity = identity(pid)
                assert start_identity is not None, 'the fixture command was not observed running'
                processes[pid] = start_identity
            for terminal in terminals:
                assert await op(op='terminal_terminate', thread=thread, process_id=terminal['processId'])
            # Termination is acknowledged before native process accounting must
            # retire the entry. Clean also verifies the separate native RPC.
            await op(op='terminal_clean', thread=thread)
            def terminated():
                deadline = time.monotonic() + 3
                while any(identity(pid) == start for pid, start in processes.items()) and time.monotonic() < deadline:
                    time.sleep(0.02)
                return all(identity(pid) != start for pid, start in processes.items())
            assert await asyncio.to_thread(terminated), 'native terminal process remained running after termination'
            profiles = await op(op='permission_profiles', cwd=str(root), page_size=1)
            assert isinstance(profiles, list)
            descendants = await op(op='descendants', thread=thread, page_size=1)
            assert descendants == [], 'fixture unexpectedly created a native descendant'
            turns = await op(op='turns_list', thread=thread, limit=1, items_view='summary')
            assert turns and turns[0]['id'] == first_turn and turns[0]['status'] == 'completed'
            await op(op='goal_set', thread=thread, params={'objective': 'Retain this isolated paused goal', 'status': 'paused'})
            other = await op(op='thread_start', params={'cwd': str(root), 'approvalPolicy': 'never', 'sandbox': 'read-only', 'ephemeral': True})
            await op(op='begin_turn', thread=other, name='other', input=[{'type': 'text', 'text': 'Keep this unrelated native turn pending.'}])
            await op(op='accept_turn', name='other')
            assert await asyncio.to_thread(unrelated_entered.wait, 3), 'unrelated native model request was not observed'
            await op(op='thread_unsubscribe', thread=thread)
            native_writer_after_unsubscribe = thread in await op(op='loaded_list')
            source = await op(op='thread_read', thread=thread, include_turns=True)
            path = Path(source['path'])
            before = hashlib.sha256(path.read_bytes()).digest()
            await op(op='thread_archive', thread=thread)
            loaded = await op(op='loaded_list')
            assert thread not in loaded and other in loaded
            await op(op='thread_unarchive', thread=thread)
            restored = await op(op='thread_read', thread=thread, include_turns=True)
            assert restored['id'] == thread
            assert 'archived_sessions' not in Path(restored['path']).parts
            assert hashlib.sha256(Path(restored['path']).read_bytes()).digest() == before
            assert (await op(op='goal_get', thread=thread))['status'] == 'paused'
            if native_handoff_driver:
                import codex_provider as private_provider
                application_state = root / 'application-state'
                application_state.mkdir(mode=0o700)
                (application_state / '.native-handoff-fixture').touch(mode=0o600)
                private = private_provider.ProviderStore(application_state / 'admin/codex-provider')
                private.save({'base_url': original.url, 'api_key': KEY, 'model': 'gpt-5.5'})
                previous = private.selection(include_key=True, include_revision=True)
                private.record_thread(thread, previous)
                private.save({'base_url': replacement.url, 'api_key': 'replacement-inspection-key', 'model': 'gpt-5.5'})
                current = private.registration()
                row = {'id': 'chat', 'backend': 'codex', 'session_id': thread, 'codex_provider': 'custom',
                       'codex_provider_revision': previous['credential_id'], 'codex_provider_binding': private_provider.binding(previous),
                       'model': 'gpt-5.5', 'effort': None, 'codex_goal': {'status': 'paused'},
                       '_codex_provider_pending': {'codex_provider': 'custom', 'codex_provider_revision': current['credential_id'],
                           'codex_provider_binding': private_provider.binding(current), 'model': 'gpt-5.5', 'effort': None, '_codex_provider_removed': False}}
                (application_state / 'sessions.json').write_text(json.dumps({'chat': row}))
                commit = await asyncio.create_subprocess_exec(str(native_handoff_driver), stdin=asyncio.subprocess.PIPE,
                    stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE, env={'PATH': '/nonexistent'})
                output, errors = await commit.communicate((json.dumps({'state': str(application_state),
                    'now': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}) + '\n').encode())
                assert commit.returncode == 0, 'native handoff process failed'
                assert KEY not in output.decode() + errors.decode() and 'replacement-inspection-key' not in output.decode() + errors.decode()
                receipt = json.loads(output)
                assert receipt.get('result', {}).get('applied') is True and receipt['pending'] is False
                persisted = json.loads((application_state / 'sessions.json').read_text())['chat']
                assert persisted['codex_provider_revision'] == current['credential_id'] and '_codex_provider_pending' not in persisted
                private.require_thread(thread, private.for_session(persisted))
            previous_owner = client
            if not native_handoff_driver:
                env['NATIVE_FIXTURE_KEY'] = 'replacement-inspection-key'
            client = await start(replacing=True)
            owners.append(client)
            await op(op='thread_resume', thread=thread, params={'cwd': str(root)})
            assert (await op(op='goal_get', thread=thread))['status'] == 'paused'
            await turn(thread, 'Continue the same native history with the replacement fixture.')
            assert previous_owner.process.returncode is None
            unrelated_gate.set()
            while True:
                receipt = await previous_owner.op({'op': 'turn_next', 'name': 'other'})
                assert 'result' in receipt
                event = receipt['result']['notification']
                if event['method'] == 'turn/completed':
                    assert event['params']['turn']['status'] == 'completed'
                    break
            await previous_owner.op({'op': 'turn_close', 'name': 'other'})
            assert len(original.requests) == 3 and len(replacement.requests) == 1
            turns = await op(op='turns_list', thread=thread, limit=4, items_view='summary')
            assert len(turns) == 2 and any(row['id'] == first_turn for row in turns)
            print(json.dumps({'surface': 'actual isolated Codex SDK and deterministic loopback models',
                              'background_terminal_created_listed_terminated_cleaned': True,
                              'os_process_termination_verified': bool(processes),
                              'native_writer_retained_after_unsubscribe': native_writer_after_unsubscribe,
                              'terminal_fixture_sandbox': 'explicit disposable danger-full-access',
                              'archive_unarchive_retained_history_bytes_and_paused_goal': True,
                              'same_thread_resumed_and_continued_at_replacement_endpoint': True,
                              'unrelated_busy_turn_kept_original_owner_and_endpoint': True,
                              'native_session_binding_transaction_and_store_resolved_sdk': bool(native_handoff_driver),
                              'application_transaction_descendants_ui_or_live_parity_accepted': False}))
        finally:
            unrelated_gate.set()
            if thread:
                try:
                    for terminal in await op(op='background_terminals', thread=thread):
                        await op(op='terminal_terminate', thread=thread, process_id=terminal['processId'])
                except (Exception, asyncio.CancelledError):
                    pass
            await asyncio.gather(*(owner.close() for owner in owners))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver', type=Path, required=True)
    parser.add_argument('--codex', type=Path, required=True)
    parser.add_argument('--handoff-driver', type=Path)
    asyncio.run(exercise(parser.parse_args()))
