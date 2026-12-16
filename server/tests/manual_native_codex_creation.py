"""Actual isolated SDK creation/Forget/adoption race with a synthetic model.

Exercises the production manager identity acknowledgement. This is not public
turn admission, desktop UI acceptance or a live-model parity check.
"""
import argparse
import asyncio
from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
import shlex
import subprocess
import tempfile
from urllib.error import HTTPError
from urllib.request import Request, urlopen

import codex_provider as provider
from server.tests.manual_native_codex_transport import Driver
from server.tests.native_responses_fixture import REPLY, ResponsesFixture
from server.tests.native_probe_responses_fixture import frames, message

SUMMARY = 'The native recovery fixture exposes this reasoning summary.'
COMMAND_OUTPUT = 'Native tool recovery fixture output'


def reasoning_response(request, number):
    output = [message(number, REPLY)]
    if 'Project the native result into a durable journal.' in json.dumps(request.get('input', [])):
        output.insert(0, {'id': f'rs_creation_{number}', 'type': 'reasoning',
                          'summary': [{'type': 'summary_text', 'text': SUMMARY}]})
    return frames(number, output)


def command_response(path, request, number):
    call_id = 'call_recovery_command'
    inputs = request.get('input', [])
    if 'Project the native result into a durable journal.' in json.dumps(inputs) and not any(
        item.get('type') == 'function_call_output' and item.get('call_id') == call_id for item in inputs
    ):
        tools = {tool.get('name') for tool in request.get('tools', [])}
        assert 'exec_command' in tools
        return frames(number, [{'id': 'fc_recovery_command', 'type': 'function_call',
            'call_id': call_id, 'name': 'exec_command', 'status': 'completed',
            'arguments': json.dumps({'cmd': 'cat ' + shlex.quote(str(path)),
                                     'max_output_tokens': 500, 'yield_time_ms': 1000})}])
    return frames(number, [message(number, REPLY)])

def assert_recovered_rows(expected, actual):
    assert len(expected) == len(actual), actual
    # A recovered reasoning item was never observed live. Its relative order
    # is checked here; an existing anchor is covered by byte-prefix equality.
    excluded = {'id', 'ts', 'reasoning_after_seq'}
    for before, after in zip(expected, actual, strict=True):
        assert {k:v for k,v in before.items() if k not in excluded} == {
            k:v for k,v in after.items() if k not in excluded}, (before, after)


@contextmanager
def native_recovery_http(options, state, codex_home, *, session='projected', action='recover-completed'):
    token = 'disposable-recovery-token'
    env = {**os.environ, 'AGENTSDOCK_AGENT_TOKEN': token}
    with subprocess.Popen([
        str(options.server_binary.resolve()), 'serve', '--state-dir', str(state),
        '--codex-bin', str(options.codex.resolve()), '--codex-home', str(codex_home),
    ], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as server:
        try:
            assert select.select([server.stdout], [], [], 10)[0], 'agentsd did not listen'
            line = server.stdout.readline()
            assert line, f'agentsd exited with {server.poll()}'
            origin = 'http://' + json.loads(line)['address']
            path = f'/internal/native/v1/codex/sessions/{session}/{action}'
            native = {'X-AgentsDock-Token': token}

            def call(headers=native, suffix='', url_path=path):
                try:
                    with urlopen(Request(origin + url_path + suffix, method='POST',
                                         headers=headers), timeout=20) as response:
                        return response.status, json.load(response)
                except HTTPError as response:
                    with response:
                        return response.code, json.load(response)
            yield call, native, path
        finally:
            if server.poll() is None:
                server.terminate()
            _, stderr = server.communicate(timeout=15)
            assert server.returncode == 0, stderr


def exercise_recovery_http(options, state, codex_home, journal_path, model):
    records = journal_path.read_bytes().splitlines(keepends=True)
    expected = [json.loads(line) for line in records]
    before_requests = len(model.requests)
    with native_recovery_http(options, state, codex_home) as (call, native, path):
        mismatch = b''.join(records[:-2]) + (
            json.dumps({**expected[-2], 'text': 'Conflicting persisted reply'}) + '\n'
        ).encode()
        journal_path.write_bytes(mismatch)
        assert call({})[0] == 401
        assert call({'Authorization': 'Bearer ' + native['X-AgentsDock-Token']})[0] == 401
        assert call(native, '?token=' + native['X-AgentsDock-Token'])[0] == 401
        assert call({**native, 'Sec-Fetch-Mode': 'cors'})[0] == 403
        assert call(url_path=path.replace('/projected/', '/missing/'))[0] == 404
        status, body = call()
        assert status == 409 and body['state'] == 'unresolved'
        assert journal_path.read_bytes() == mismatch
        if options.with_reasoning:
            reordered = b''.join((records[0], *(
                (json.dumps({**event, 'seq': seq}) + '\n').encode()
                for seq, event in enumerate(reversed(expected[1:-1]), 2)
            )))
            journal_path.write_bytes(reordered)
            status, body = call()
            assert status == 409 and body['state'] == 'unresolved'
            assert journal_path.read_bytes() == reordered
        if options.with_command:
            changed = {**expected[2], 'output': 'Conflicting persisted command output'}
            conflicting_tool = b''.join(records[:2]) + (json.dumps(changed) + '\n').encode()
            journal_path.write_bytes(conflicting_tool)
            status, body = call()
            assert status == 409 and body['state'] == 'unresolved'
            assert journal_path.read_bytes() == conflicting_tool
        for missing in range(1, len(records)):
            prefix = b''.join(records[:-missing])
            journal_path.write_bytes(prefix)
            assert call() == (200, {'state': 'recovered'})
            repaired = journal_path.read_bytes()
            assert repaired.startswith(prefix)
            actual = [json.loads(line) for line in repaired.splitlines()]
            assert_recovered_rows(expected, actual)
            assert call() == (200, {'state': 'idle'})
            assert journal_path.read_bytes() == repaired
        assert len(model.requests) == before_requests


async def exercise(options):
    os.umask(0o077)
    command_source = None
    responder = reasoning_response if options.with_reasoning else None
    if options.with_command:
        def responder(request, number):
            return command_response(command_source, request, number)
    with tempfile.TemporaryDirectory(prefix='native-owned-creation-') as directory, ResponsesFixture(
        key='synthetic-owned-key', responder=responder
    ) as model:
        root=Path(directory)
        if options.with_command:
            command_source = root / 'tool-input.txt'
            command_source.write_text(COMMAND_OUTPUT + '\n')
        home=root/'home';codex_home=home/'.codex';codex_home.mkdir(parents=True)
        auth=codex_home/'auth.json'
        auth.write_text(json.dumps({'auth_mode':'apikey','OPENAI_API_KEY':'unrelated-normal-synthetic-key'}))
        config=codex_home/'config.toml';config.write_text('[analytics]\nenabled=false\n')
        originals={path:path.read_bytes() for path in (auth,config)}
        state=root/'state';state.mkdir(mode=0o700)
        (state/'.native-manager-fixture').touch(mode=0o600)
        (state/'sessions.json').write_text('{}')
        private=provider.ProviderStore(state/'admin/codex-provider')
        private.save({'base_url':model.url,'api_key':'synthetic-owned-key','model':'gpt-5.5'})
        selected=private.selection(include_revision=True)
        fields={'codex_provider':'custom','codex_provider_binding':provider.binding(selected),
                'codex_provider_revision':selected['credential_id']}
        environment={'HOME':str(home),'CODEX_HOME':str(codex_home),'PATH':'/usr/bin:/bin'}
        setup={'state':str(state),'rollout_root':str(codex_home/'sessions'),
               'archived_rollout_root':str(codex_home/'archived_sessions')}
        client=await Driver.start(options.driver,options.codex,root,environment,options=setup)
        try:
            await client.op({'op':'seed','row':{'id':'coordinated','backend':'codex',**fields,
                'codex_provider_binding':provider.legacy_binding(selected)}})
            params={'cwd':str(root),'approvalPolicy':'never','sandbox':'read-only'}
            assert 'result' in await client.op({'op':'begin_thread_work','id':'coordinated','name':'coordinated','params':params})
            coordinated=(await client.op({'op':'finish_owned','name':'coordinated'}))['result']
            assert not coordinated['pending']
            assert coordinated['binding']=={'binding':provider.binding(selected),'credential_id':selected['credential_id']}
            durable=json.loads((state/'sessions.json').read_text())['coordinated']
            assert durable['session_id']==coordinated['thread'] and durable['backend_locked']
            assert '_codex_creation_pending' not in durable
            assert 'result' in await client.op({'op':'begin_thread_work','id':'coordinated','name':'reused','params':params})
            reused=(await client.op({'op':'finish_owned','name':'reused'}))['result']
            assert reused==coordinated
            acquired=(await client.op({'op':'acquire','id':'coordinated','name':'coordinated-owner'}))['result']
            assert 'result' in await client.op({'name':'coordinated-owner','method':'turn/start','params':{
                'threadId':coordinated['thread'],'input':[{'type':'text','text':'Check durable application creation.'}]}})
            while True:
                event=(await client.op({'op':'event','generation':acquired['generation']}))['result']
                if event['method']=='turn/completed' and event['params']['threadId']==coordinated['thread']:
                    assert event['params']['turn']['status']=='completed'
                    break
            await client.close()
            client=await Driver.start(options.driver,options.codex,root,environment,options=setup)
            reopened=await client.op({'op':'begin_thread_work','id':'coordinated','name':'reopened','params':params})
            assert 'result' in reopened,reopened
            restored=(await client.op({'op':'finish_owned','name':'reopened'}))['result']
            assert restored['thread']==coordinated['thread'] and restored['binding']==coordinated['binding']
            await client.op({'op':'seed','row':{'id':'projected','backend':'codex',**fields}})
            # This isolated runner cannot create the bubblewrap network
            # namespace. Only the fixed local fixture read uses this override.
            projected_params = {**params, 'sandbox':'danger-full-access'} if options.with_command else params
            accepted=await client.op({'op':'begin_admitted_turn','id':'projected','name':'projected','params':projected_params,
                'display':{'prompt':'Project the native result into a durable journal.','file_ids':[]},
                'input':[{'type':'text','text':'Project the native result into a durable journal.'}]})
            assert 'result' in accepted,accepted
            receipt=await client.op({'op':'wait_admitted','name':'projected'})
            assert receipt['result']=={'run_id':'fixture-run','queued':False},receipt
            projected=await client.op({'op':'finish_admitted','name':'projected'})
            assert 'result' in projected,projected
            assert projected['result']['terminal']['status']=='completed'
            journal=[json.loads(line) for line in (state/'sessions/projected/events.jsonl').read_text().splitlines()]
            assert [event['text'] for event in journal if event['type']=='assistant_text']==[REPLY]
            if options.with_reasoning:
                assert [event['type'] for event in journal] == [
                    'turn_started', 'reasoning_summary', 'assistant_text', 'turn_finished']
                assert journal[1]['text'] == SUMMARY
                assert journal[1]['reasoning_after_seq'] == journal[0]['seq']
            if options.with_command:
                assert [event['type'] for event in journal] == [
                    'turn_started', 'tool_started', 'tool_finished', 'assistant_text', 'turn_finished'], journal
                assert journal[2]['exit_code'] == 0 and journal[2]['output'].strip() == COMMAND_OUTPUT
                command_source.write_text('Changed after the original command completed.\n')
            assert all(event['provider_thread_id']==projected['result']['thread'] for event in journal if event['type']!='turn_started')
            assert journal[0]['type']=='turn_started' and journal[-1]['type']=='turn_finished'
            assert journal[-1]['exit_code']==0 and journal[-1]['result_text']==REPLY
            assert projected['result']['application_lifecycle_recorded']
            await client.op({'op':'acquire','id':'projected','name':'projected-owner'})
            native=(await client.op({'name':'projected-owner','method':'thread/read','params':{
                'threadId':projected['result']['thread'],'includeTurns':True}}))['result']['thread']
            assert any(item.get('type')=='userMessage' and any(item.get(key)=='fixture-run'
                for key in ('clientId','id','clientUserMessageId'))
                for turn in native['turns'] for item in turn.get('items',[])), 'native run correlation missing'
            original_journal=(state/'sessions/projected/events.jsonl').read_bytes()
            requests_before=len(model.requests)
            await client.close()
            client=await Driver.start(options.driver,options.codex,root,environment,options=setup)
            assert 'result' in await client.op({'op':'begin_admitted_turn','id':'projected','name':'cached'})
            assert await client.op({'op':'wait_admitted','name':'cached'})==receipt
            assert len(model.requests)==requests_before
            assert (state/'sessions/projected/events.jsonl').read_bytes()==original_journal
            # Isolated crash image: native history reached completion before
            # the application could publish its terminal row.
            journal_path = state/'sessions/projected/events.jsonl'
            without_terminal = b''.join(original_journal.splitlines(keepends=True)[:-1])
            journal_path.write_bytes(without_terminal)
            recovery = await client.op({'op':'inspect_run_recovery','id':'projected'})
            assert recovery == {'result': {'run':'fixture-run', 'thread':projected['result']['thread'],
                'turn':journal[-1]['provider_turn_id'], 'status':'Completed'}}, recovery
            assert len(model.requests) == requests_before
            assert journal_path.read_bytes() == without_terminal
            recovered = {'result': {'state':'recovered', 'turn':journal[-1]['provider_turn_id']}}
            conflicting = b''.join(original_journal.splitlines(keepends=True)[:-2]) + (
                json.dumps({**journal[-2], 'text':'Different persisted text'}) + '\n').encode()
            journal_path.write_bytes(conflicting)
            assert await client.op({'op':'reconcile_completed_run','id':'projected'}) == recovery
            assert journal_path.read_bytes() == conflicting
            for missing in range(1, len(journal)):
                prefix = b''.join(original_journal.splitlines(keepends=True)[:-missing])
                journal_path.write_bytes(prefix)
                settled = await client.op({'op':'reconcile_completed_run','id':'projected'})
                assert settled == recovered, settled
                assert journal_path.read_bytes().startswith(prefix)
                repaired = [json.loads(line) for line in journal_path.read_text().splitlines()]
                assert_recovered_rows(journal, repaired)
                snapshot = journal_path.read_bytes()
                assert await client.op({'op':'reconcile_completed_run','id':'projected'}) == {
                    'result': {'state':'idle'}}
                assert journal_path.read_bytes() == snapshot
            assert len(model.requests) == requests_before
            if options.server_binary:
                await client.close()
                await asyncio.to_thread(exercise_recovery_http, options, state, codex_home, journal_path, model)
                client = await Driver.start(options.driver,options.codex,root,environment,options=setup)
                successor = await client.op({'op':'begin_admitted_turn','id':'projected','name':'successor',
                    'request_id':'request_successor','run':'successor-run','params':params})
                assert 'result' in successor, successor
                accepted = await client.op({'op':'wait_admitted','name':'successor'})
                assert accepted == {'result':{'run_id':'successor-run','queued':False}}, accepted
                finished = await client.op({'op':'finish_admitted','name':'successor'})
                assert finished['result']['terminal']['status'] == 'completed', finished
                assert len(model.requests) == requests_before + 1
            await client.op({'op':'seed','row':{'id':'chat','backend':'codex',**fields}})
            acquired=await client.op({'op':'acquire','id':'chat','name':'owner'})
            assert 'result' in acquired,acquired
            generation=acquired['result']['generation']
            thread=(await client.op({'op':'start_thread','name':'owner','params':{
                'cwd':str(root),'approvalPolicy':'never','sandbox':'read-only'}}))['result']
            assert 'result' in await client.op({'op':'forget'})
            acknowledged=await client.op({'op':'bind_created','id':'chat','name':'owner','thread':thread})
            assert 'result' in acknowledged,acknowledged
            rows=json.loads((state/'sessions.json').read_text())
            assert rows['chat']['session_id']==thread
            await client.op({'op':'seed','row':{'id':'new','backend':'codex',**fields}})
            denied=await client.op({'op':'acquire','id':'new','name':'new'})
            assert denied['error']['status']==409,denied
            started=await client.op({'name':'owner','method':'turn/start','params':{
                'threadId':thread,'input':[{'type':'text','text':'Complete the already-owned creation check.'}]}})
            assert 'result' in started,started
            while True:
                event=(await client.op({'op':'event','generation':generation}))['result']
                if event['method']=='turn/completed' and event['params']['threadId']==thread:
                    assert event['params']['turn']['status']=='completed',event
                    break
            assert len(model.requests)==3 + bool(options.server_binary) + options.with_command
            assert all(path.read_bytes()==original for path,original in originals.items())
            print(json.dumps({'surface':'production manager + actual isolated Codex SDK + synthetic Responses model',
                'application_creation_durably_published_before_callback':True,'repeated_preparation_reuses_identity':True,
                'actual_native_identity_resumed_after_restart':True,
                'typed_native_turn_projected_into_durable_journal':True,
                'native_send_receipt_and_terminal_lifecycle_recorded':True,
                'accepted_receipt_reused_after_restart_without_native_dispatch':True,
                'native_user_message_correlated_by_application_run_id':True,
                'native_completion_identified_from_unsettled_journal':True,
                'native_completion_reconciled_without_duplicate_output':True,
                'native_recovery_verified_over_http':bool(options.server_binary),
                'reasoning_summary_recovered_in_order':options.with_reasoning,
                'completed_command_output_recovered':options.with_command,
                'creation_acknowledged_after_forget':True,'new_revoked_owner_denied':True,
                'already_owned_generation_completed':True,'normal_auth_and_config_unchanged':True,
                'public_turn_api_or_live_model_or_desktop_acceptance':False}))
        finally:
            await client.close()


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver',type=Path,required=True)
    parser.add_argument('--codex',type=Path,required=True)
    parser.add_argument('--server-binary',type=Path)
    scenario = parser.add_mutually_exclusive_group()
    scenario.add_argument('--with-reasoning', action='store_true')
    scenario.add_argument('--with-command', action='store_true')
    asyncio.run(exercise(parser.parse_args()))
