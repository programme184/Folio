"""Exercise real Codex Stop and restart recovery against a held model response."""
import argparse
import asyncio
import json
import os
from pathlib import Path
import tempfile
from threading import Event

import codex_provider as provider
from server.tests.manual_native_codex_creation import assert_recovered_rows, native_recovery_http
from server.tests.manual_native_codex_transport import Driver
from server.tests.native_probe_responses_fixture import frames, message
from server.tests.native_responses_fixture import REPLY, ResponsesFixture

PARTIAL = 'A partial reasoning summary received before stopping the turn.'
COMPLETE = 'An earlier completed reasoning summary.'


def reasoning_response(number, mixed):
    output = [message(number, REPLY)]
    if number == 1:
        output.insert(0, {'id': 'rs_interrupted', 'type': 'reasoning',
                          'summary': [{'type': 'summary_text', 'text': PARTIAL}]})
        if mixed:
            output.insert(0, {'id': 'rs_complete', 'type': 'reasoning',
                              'summary': [{'type': 'summary_text', 'text': COMPLETE}]})
    return frames(number, output)


def recover_over_http(options, state, codex_home, original, model):
    journal = state / 'sessions/stopped/events.jsonl'
    start, *middle, terminal = original.splitlines(keepends=True)
    prefix = b''.join((start, *middle))
    native_terminal = json.loads(terminal)
    requests = len(model.requests)
    journal.write_bytes(start)
    with native_recovery_http(options, state, codex_home, session='stopped',
                              action='recover-terminal') as (call, native, path):
        assert call({})[0] == 401
        assert call(url_path=path.replace('recover-terminal', 'recover-completed'))[0] == 409
        assert journal.read_bytes() == start
        partial = {
            'id': 'fixture-unproven-output', 'seq': 2, 'type': 'reasoning_summary',
            'ts': native_terminal['ts'], 'backend': 'codex', 'session_id': 'stopped',
            'run_id': native_terminal['run_id'], 'provider_thread_id': native_terminal['provider_thread_id'],
            'provider_turn_id': native_terminal['provider_turn_id'],
            'partial': True, 'text': 'Keep this existing partial reasoning.',
        }
        conflicting = start + (json.dumps(partial) + '\n').encode()
        journal.write_bytes(conflicting)
        assert call()[0] == 409
        assert journal.read_bytes() == conflicting
        if middle:
            partial = json.loads(middle[0])
            for change in (
                {'provider_turn_id': 'foreign-turn'},
                {'run_id': 'foreign-application-run'},
                {'reasoning_after_seq': partial['seq']},
            ):
                conflicting = start + (json.dumps({**partial, **change}) + '\n').encode()
                journal.write_bytes(conflicting)
                assert call()[0] == 409
                assert journal.read_bytes() == conflicting
        if options.with_mixed_reasoning:
            partial = json.loads(middle[-1])
            missing_earlier_item = start + (
                json.dumps({**partial, 'seq': 2, 'reasoning_after_seq': 1}) + '\n'
            ).encode()
            journal.write_bytes(missing_earlier_item)
            assert call()[0] == 409
            assert journal.read_bytes() == missing_earlier_item
        prefixes = (start, prefix) if options.with_completed_reasoning else (prefix,)
        for durable in prefixes:
            journal.write_bytes(durable)
            result = call()
            assert result == (200, {'state': 'recovered'}), result
            recovered = journal.read_bytes()
            assert recovered.startswith(durable)
            assert_recovered_rows([json.loads(line) for line in original.splitlines()],
                                  [json.loads(line) for line in recovered.splitlines()])
            assert call() == (200, {'state': 'idle'})
            assert journal.read_bytes() == recovered
    assert len(model.requests) == requests


async def exercise(options):
    os.umask(0o077)
    gate = Event()
    streamed = options.with_partial or options.with_completed_reasoning or options.with_mixed_reasoning
    # Pause either after the summary delta, or after the completed reasoning
    # item and before the final answer starts.
    pause_after = 10 if options.with_mixed_reasoning else 7 if options.with_completed_reasoning else 4
    stream_options = (
        {'responder': lambda _, number: reasoning_response(number, options.with_mixed_reasoning),
         'stream_pause': (pause_after, gate)}
        if streamed else {'gate': gate}
    )
    with tempfile.TemporaryDirectory(prefix='native-interruption-recovery-') as directory, \
            ResponsesFixture(**stream_options) as model:
        root = Path(directory)
        home = root / 'home'
        codex_home = home / '.codex'
        codex_home.mkdir(parents=True)
        (codex_home / 'config.toml').write_text('[analytics]\nenabled=false\n')
        state = root / 'state'
        state.mkdir(mode=0o700)
        (state / '.native-manager-fixture').touch(mode=0o600)
        (state / 'sessions.json').write_text('{}')
        private = provider.ProviderStore(state / 'admin/codex-provider')
        private.save({'base_url': model.url, 'api_key': 'native-protocol-fixture', 'model': 'gpt-5.5'})
        selected = private.selection(include_revision=True)
        env = {'HOME': str(home), 'CODEX_HOME': str(codex_home), 'PATH': '/usr/bin:/bin'}
        setup = {'state': str(state), 'rollout_root': str(codex_home / 'sessions'),
                 'archived_rollout_root': str(codex_home / 'archived_sessions')}
        params = {'cwd': str(root), 'approvalPolicy': 'never', 'sandbox': 'read-only'}
        client = await Driver.start(options.driver, options.codex, root, env, options=setup)
        try:
            await client.op({'op': 'seed', 'row': {'id': 'stopped', 'backend': 'codex',
                'codex_provider': 'custom', 'codex_provider_binding': provider.binding(selected),
                'codex_provider_revision': selected['credential_id']}})
            if streamed:
                observed = await client.op({'op': 'acquire', 'id': 'stopped', 'name': 'observer'})
                assert 'result' in observed, observed
            assert 'result' in await client.op({'op': 'begin_admitted_turn', 'id': 'stopped',
                                                 'name': 'stop', 'params': params})
            accepted = await client.op({'op': 'wait_admitted', 'name': 'stop'})
            assert accepted == {'result': {'run_id': 'fixture-run', 'queued': False}}, accepted
            assert await asyncio.to_thread(model.entered.wait, 5)
            if streamed:
                for _ in range(40):
                    event = (await client.op({'op': 'event', 'name': 'observer'}))['result']
                    if options.with_completed_reasoning:
                        item = event['params'].get('item', {})
                        if event['method'] == 'item/completed' and item.get('type') == 'reasoning':
                            assert item['summary'] == [PARTIAL], item
                            break
                    elif event['method'] == 'item/reasoning/summaryTextDelta' and event['params']['delta'] == PARTIAL:
                        break
                else:
                    raise AssertionError('expected native reasoning notification not received')
            assert 'result' in await client.op({'op': 'stop_admitted', 'name': 'stop'})
            stopped = await client.op({'op': 'finish_admitted', 'name': 'stop'})
            assert stopped['result']['terminal']['status'] == 'interrupted', stopped
            original = (state / 'sessions/stopped/events.jsonl').read_bytes()
            records = [json.loads(line) for line in original.splitlines()]
            reasoning_count = 2 if options.with_mixed_reasoning else int(streamed)
            expected = ['turn_started', *(['reasoning_summary'] * reasoning_count), 'turn_finished']
            assert [event['type'] for event in records] == expected, records
            if streamed:
                summary = records[-2]
                assert bool(summary.get('partial')) == (options.with_partial or options.with_mixed_reasoning), summary
                assert summary['text'] == PARTIAL
                assert summary['reasoning_after_seq'] == records[-3]['seq']
                if options.with_mixed_reasoning:
                    assert records[1]['text'] == COMPLETE and not records[1].get('partial')
            assert records[-1]['stopped'] and records[-1]['exit_code'] is None
        finally:
            gate.set()
            await client.close()
        await asyncio.to_thread(recover_over_http, options, state, codex_home, original, model)
        successor = await Driver.start(options.driver, options.codex, root, env, options=setup)
        try:
            assert 'result' in await successor.op({'op': 'begin_admitted_turn', 'id': 'stopped',
                'name': 'next', 'request_id': 'request_successor', 'run': 'successor-run', 'params': params})
            accepted = await successor.op({'op': 'wait_admitted', 'name': 'next'})
            assert accepted == {'result': {'run_id': 'successor-run', 'queued': False}}, accepted
            completed = await successor.op({'op': 'finish_admitted', 'name': 'next'})
            assert completed['result']['terminal']['status'] == 'completed', completed
        finally:
            await successor.close()
        print('Verified original native interruption, restart through authenticated HTTP, '
              'conflicting output preservation, repeat recovery and a successor.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver', type=Path, required=True)
    parser.add_argument('--codex', type=Path, required=True)
    parser.add_argument('--server-binary', type=Path, required=True)
    scenario = parser.add_mutually_exclusive_group()
    scenario.add_argument('--with-partial', action='store_true')
    scenario.add_argument('--with-completed-reasoning', action='store_true')
    scenario.add_argument('--with-mixed-reasoning', action='store_true')
    asyncio.run(exercise(parser.parse_args()))
