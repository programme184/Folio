"""Actual CLI turns using Rust selection of archived synthetic credentials.

Two loopback model stubs distinguish the original and replacement endpoint/key.
This is not live model/desktop parity, provider settings UI or update acceptance.
"""
import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import tempfile
import codex_provider as provider
from server.tests.manual_native_codex_transport import Driver
from server.tests.manual_native_codex_forks import fixture_config
from server.tests.native_responses_fixture import ResponsesFixture,KEY,REPLY


async def exercise(options):
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix='native-archived-credential-sdk-') as directory, ResponsesFixture() as original, ResponsesFixture(key='replacement-native-synthetic-key') as replacement:
        root=Path(directory);home=root/'home';codex=home/'.codex';codex.mkdir(parents=True)
        # Native home deliberately defaults to the replacement profile. Rust
        # must select/override it for the existing original conversation.
        (codex/'config.toml').write_text(fixture_config(replacement.url))
        normal_auth=codex/'auth.json'
        normal_auth.write_text(json.dumps({'auth_mode':'apikey','OPENAI_API_KEY':'normal-file-synthetic-key'}))
        normal_auth_before=normal_auth.read_bytes()
        state=root/'state'
        store=provider.ProviderStore(state/'admin/codex-provider')
        old={'base_url':original.url,'model':'gpt-5.5','api_key':KEY}
        new={'base_url':replacement.url,'model':'gpt-5.5','api_key':'replacement-native-synthetic-key'}
        async def write_settings(op):
            process=await asyncio.create_subprocess_exec(str(options.credentials_driver),stdin=asyncio.subprocess.PIPE,stdout=asyncio.subprocess.PIPE,stderr=asyncio.subprocess.PIPE,env={'PATH':'/nonexistent'})
            output,_=await asyncio.wait_for(process.communicate((json.dumps({'state':str(state),'operations':[op]})+'\n').encode()),10)
            assert process.returncode==0
            receipt=json.loads(output)[0];assert 'result' in receipt
            return receipt['result']
        original_revision=await write_settings({'op':'save','selection':old})
        assert store.revision()==original_revision
        old_scope={'binding':provider.binding(old),'credential_id':original_revision}
        env={'HOME':str(home),'CODEX_HOME':str(codex),'PATH':'/usr/bin:/bin',
             'NATIVE_FIXTURE_KEY':new['api_key'],'OPENAI_API_KEY':'unrelated-normal-synthetic-key',
             'XDG_CONFIG_HOME':str(root/'config'),'XDG_CACHE_HOME':str(root/'cache')}
        async def start(scope):
            return await Driver.start(options.driver,options.codex,root,env,options={'state_dir':str(state),'binding':scope,'credentials':True})
        client=await start(old_scope)
        async def op(**operation):
            result=await client.op(operation)
            assert 'result' in result,(operation['op'],result.get('status'),result.get('error'))
            return result['result']
        async def turn(parent):
            result=await op(op='turn',thread=parent,input=[{'type':'text','text':'Return the deterministic fixture reply.'}])
            assert result['events'][-1]['params']['turn']['status']=='completed'
            assert REPLY in json.dumps(result)
            return result['turn']
        try:
            params={'cwd':str(root),'ephemeral':False,'approvalPolicy':'never','sandbox':'read-only'}
            parent=await op(op='start',params=params)
            await turn(parent)
            assert len(original.requests)==1 and replacement.requests==[]
            await client.close()
            new_revision=await write_settings({'op':'save','selection':new})
            new_scope={'binding':provider.binding(new),'credential_id':new_revision}
            client=await start(old_scope)
            await op(op='resume',thread=parent,params={'cwd':str(root),'approvalPolicy':'never','sandbox':'read-only'})
            last_turn=await turn(parent)
            assert len(original.requests)==2 and replacement.requests==[], 'archived thread crossed endpoint/key scope'
            source=await op(op='read',thread=parent);path=Path(source['path']);path.relative_to(root)
            digest=hashlib.sha256(path.read_bytes()).digest()
            orphan=await op(op='fork',thread=parent,turn=last_turn,params={'cwd':str(root),'ephemeral':False,'deferGoalContinuation':True})
            await client.close();client=await start(new_scope)
            assert (await op(op='ledger'))['startup']==[orphan]
            assert await op(op='recover_from_store',thread=orphan)=='Resolved'
            assert (await op(op='ledger'))['pending']==[]
            assert (await client.op({'op':'read','thread':orphan}))['error']=='native Rejected'
            assert len(original.requests)==2 and replacement.requests==[]
            assert hashlib.sha256(path.read_bytes()).digest()==digest
            # Forget must reject the original revision before creating an SDK
            # and leave a later orphan recoverable.
            await client.close();client=await start(old_scope)
            orphan=await op(op='fork',thread=parent,turn=last_turn,params={'cwd':str(root),'ephemeral':False,'deferGoalContinuation':True})
            await client.close();await write_settings({'op':'reset'})
            client=await start({'binding':None,'credential_id':None})
            rejected=await client.op({'op':'recover_from_store','thread':orphan})
            assert rejected['status']==409
            assert (await op(op='ledger'))['pending']==[orphan]
            assert hashlib.sha256(path.read_bytes()).digest()==digest
            assert normal_auth.read_bytes()==normal_auth_before
            print(json.dumps({'surface':'real isolated Codex CLI + Rust archived credential reader and recovery; two loopback model stubs',
                              'native_save_replace_and_forget':True,'original_endpoint_key_used_before_and_after_replacement':True,
                              'replacement_model_endpoint_received_no_requests':True,'archived_orphan_recovered_from_current_profile':True,
                              'forget_rejected_before_recovery_process_and_reference_retained':True,
                              'parent_history_bytes_preserved':True,'synthetic_normal_auth_file_bytes_preserved':True,'live_model_desktop_or_settings_ui_acceptance':False}))
        finally:await client.close()


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver',type=Path,required=True)
    parser.add_argument('--codex',type=Path,required=True)
    parser.add_argument('--credentials-driver',type=Path,required=True)
    asyncio.run(exercise(parser.parse_args()))
