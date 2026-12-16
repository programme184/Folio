"""Actual SDK manager sharing and event-driven handoff, synthetic models only.

No public app transport, live-model/native-client parity or signed update claim.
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
    def source_response(_request, number):
        if number == 1:
            return frames(number, [{'id':'fc_manager_plan','type':'function_call','call_id':'call_manager_plan',
                'name':'update_plan','arguments':json.dumps({'plan':[{'step':'Retain MANAGER_TOOL_CONTEXT','status':'completed'}]}),'status':'completed'}])
        if number == 3:
            entered.set()
            assert gate.wait(30), 'original unrelated native turn was not released'
        return frames(number,[message(number,'Original manager generation response.')])
    from_normal = options.direction == 'normal-to-custom'
    with tempfile.TemporaryDirectory(prefix='native-manager-') as directory, ResponsesFixture(key='source-manager-key',responder=source_response) as source, ResponsesFixture(key='target-manager-key') as target:
        root=Path(directory); home=root / 'home'; codex_home=home / '.codex'
        codex_home.mkdir(parents=True)
        normal_url=source.url if from_normal else target.url
        normal_key='source-manager-key' if from_normal else 'target-manager-key'
        config=codex_home / 'config.toml'
        config.write_text('cli_auth_credentials_store="file"\nmodel="gpt-5.5"\nmodel_reasoning_effort="low"\nmodel_reasoning_summary="none"\nopenai_base_url='+json.dumps(normal_url)+'\n[tools.update_plan]\nenabled=true\n[analytics]\nenabled=false\n[features]\ngoals=true\n')
        auth=codex_home / 'auth.json';auth.write_text(json.dumps({'auth_mode':'apikey','OPENAI_API_KEY':normal_key}))
        protected={path:path.read_bytes() for path in (config,auth)}
        state=root / 'application-state';state.mkdir(mode=0o700)
        (state / '.native-manager-fixture').touch(mode=0o600);(state / 'sessions.json').write_text('{}')
        private=provider.ProviderStore(state / 'admin/codex-provider')
        if not from_normal:
            private.save({'base_url':source.url,'api_key':'source-manager-key','model':'gpt-5.5'})
            old=private.selection(include_revision=True)
        else: old=None
        private.save({'base_url':target.url,'api_key':'target-manager-key','model':'gpt-5.5'})
        current=private.registration()
        active={'codex_provider':'default'} if from_normal else {'codex_provider':'custom',
            'codex_provider_revision':old['credential_id'],'codex_provider_binding':provider.binding(old)}
        environment={'HOME':str(home),'CODEX_HOME':str(codex_home),'PATH':'/usr/bin:/bin',
            'XDG_CONFIG_HOME':str(root / 'config'),'XDG_CACHE_HOME':str(root / 'cache')}
        client=await Driver.start(options.driver,options.codex,root,environment,options={'state':str(state),
            'rollout_root':str(codex_home / 'sessions'),'archived_rollout_root':str(codex_home / 'archived_sessions'),
            'timeout_ms':10000})
        async def raw(name,method,params):
            response=await client.op({'name':name,'method':method,'params':params})
            assert 'result' in response,response
            return response['result']
        async def complete(name,thread,generation):
            while True:
                event=(await client.op({'op':'event','name':name,'generation':generation}))['result']
                if event['method']=='turn/completed' and event['params']['threadId']==thread:
                    assert event['params']['turn']['status']=='completed'
                    return
        async def pending_until(wanted):
            status=(await client.op({'op':'pending_state','name':'pending'}))['result']
            for _ in range(12):
                if status['state']==wanted:return status
                if status['state']=='failed' and status['status']!=409:raise AssertionError(status)
                status=(await client.op({'op':'pending_changed','name':'pending'}))['result']
            raise AssertionError(status)
        try:
            for id in ('chat','other'):
                await client.op({'op':'seed','row':{'id':id,'backend':'codex','model':'gpt-5.5',**active}})
            original=(await client.op({'op':'acquire','id':'chat','name':'main'}))['result']['generation']
            thread=(await client.op({'op':'start_thread','name':'main','params':{'cwd':str(root),'approvalPolicy':'never','sandbox':'read-only'}}))['result']
            await client.op({'op':'bind_created','name':'main','thread':thread})
            native=(await raw('main','thread/read',{'threadId':thread,'includeTurns':False}))['thread']
            saved_id=native['modelProvider']
            await raw('main','turn/start',{'threadId':thread,'input':[{'type':'text','text':'Keep MANAGER_ORIGINAL_CONTEXT on this exact thread.'}]})
            await complete('main',thread,original)
            await raw('main','thread/goal/set',{'threadId':thread,'objective':'Keep original paused goal','status':'paused'})
            history=Path((await raw('main','thread/read',{'threadId':thread,'includeTurns':True}))['thread']['path'])
            before=hashlib.sha256(history.read_bytes()).digest()
            other_generation=(await client.op({'op':'acquire','id':'other','name':'other'}))['result']['generation']
            assert other_generation==original
            other=(await client.op({'op':'start_thread','name':'other','params':{'cwd':str(root),'approvalPolicy':'never','sandbox':'read-only'}}))['result']
            await client.op({'op':'bind_created','id':'other','name':'other','thread':other})
            await raw('other','turn/start',{'threadId':other,'input':[{'type':'text','text':'Hold the old manager turn while its sibling changes route.'}]})
            assert await asyncio.to_thread(entered.wait,8)
            if not from_normal:
                await client.op({'op':'forget'})
                # Existing work keeps its immutable SDK; a new owner must not
                # gain a revoked key merely because that SDK is cached.
                await client.op({'op':'seed','row':{'id':'revoked','backend':'codex',**active}})
                assert (await client.op({'op':'acquire','id':'revoked','name':'revoked'}))['error']['status']==409
            row=(await client.op({'op':'sessions'}))['result']['chat']
            row['_codex_provider_pending']={'codex_provider':'custom','codex_provider_revision':current['credential_id'],
                'codex_provider_binding':provider.binding(current),'model':'gpt-5.5'} if from_normal else {
                'codex_provider':'default','codex_provider_revision':None,'codex_provider_binding':None,
                '_codex_provider_removed':False,'model':'gpt-5.5'}
            await client.op({'op':'seed','row':row})
            await client.op({'op':'schedule','name':'pending'})
            assert (await pending_until('failed'))['status']==409
            await client.op({'op':'unlease','name':'main'})
            # No apply/poll/retry command: the dropped borrower wakes the host.
            assert (await pending_until('applied'))['value']=={'applied':True,'id':'chat'}
            assert hashlib.sha256(history.read_bytes()).digest()==before
            replacement=(await client.op({'op':'acquire','id':'chat','name':'main'}))['result']['generation']
            assert replacement!=original
            resumed=await client.op({'op':'resume_thread','name':'main','thread':thread,'params':{'cwd':str(root)}})
            assert resumed.get('result')==thread,resumed
            assert (await raw('main','thread/read',{'threadId':thread,'includeTurns':True}))['thread']['modelProvider']==saved_id
            assert (await raw('main','thread/goal/get',{'threadId':thread}))['goal']['status']=='paused'
            await raw('main','turn/start',{'threadId':thread,'input':[{'type':'text','text':'Continue on the original thread after the manager handoff.'}]})
            await complete('main',thread,replacement)
            assert len(target.requests)==1
            context=json.dumps(target.requests[0]['input'])
            assert all(marker in context for marker in ('MANAGER_ORIGINAL_CONTEXT','MANAGER_TOOL_CONTEXT','Plan updated','Original manager generation response.'))
            if from_normal:
                await client.op({'op':'seed','row':{'id':'third','backend':'codex','codex_provider':'default'}})
                assert (await client.op({'op':'acquire','id':'third','name':'third'}))['result']['generation']==original
            gate.set();await complete('other',other,original)
            assert len(source.requests)==3
            persisted=(await client.op({'op':'sessions'}))['result']['chat']
            assert '_codex_provider_pending' not in persisted
            private.require_thread(thread,private.for_session(persisted))
            # The adopted replacement must carry the same production durable
            # fork adapter as first-start generations, before offering a child.
            parent_bytes=history.read_bytes()
            child=(await client.op({'op':'fork_thread','name':'main','thread':thread,'params':{'cwd':str(root)}}))['result']
            expected_binding={'binding':provider.binding(current),'credential_id':current['credential_id']} if from_normal else {'binding':None,'credential_id':None}
            assert child['pending'] and child['binding']==expected_binding,child
            assert history.read_bytes()==parent_bytes
            assert (await raw('main','thread/goal/get',{'threadId':thread}))['goal']['status']=='paused'
            assert all(path.read_bytes()==original_bytes for path,original_bytes in protected.items())
            print(json.dumps({'surface':'production Rust manager and actual isolated SDK; synthetic model',
                'direction':options.direction,'shared_source_generation':True,'event_driven_handoff_after_borrower_settles':True,
                'same_thread_provider_tool_context_goal_and_history':True,'unrelated_old_work_completed':True,
                'normal_auth_and_config_unchanged':True,'revoked_key_denied_to_new_owner':not from_normal,
                'replacement_fork_binding_durable_before_child_receipt':True,
                'public_app_and_live_content_accepted':False}))
        finally:
            gate.set();await client.close()


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver',type=Path,required=True)
    parser.add_argument('--codex',type=Path,required=True)
    parser.add_argument('--direction',choices=['normal-to-custom','custom-to-normal'],required=True)
    asyncio.run(exercise(parser.parse_args()))
