"""Real CLI + Rust registry/fork application service, deterministic model stub.

This exercises durable thread handoff/recovery, not the desktop/API workflow,
live model output, full fork policy/goal admission or credential selection.
"""
import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import tempfile

from server.tests.manual_native_codex_transport import Driver
from server.tests.manual_native_codex_forks import fixture_config
from server.tests.native_responses_fixture import ResponsesFixture, KEY, REPLY


async def exercise(options):
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix='native-fork-application-') as directory, ResponsesFixture() as model:
        root = Path(directory)
        home = root/'home'
        codex_home = home/'.codex'
        codex_home.mkdir(parents=True)
        (codex_home/'config.toml').write_text(fixture_config(model.url))
        env = {'HOME':str(home), 'CODEX_HOME':str(codex_home), 'PATH':'/usr/bin:/bin',
               'NATIVE_FIXTURE_KEY':KEY, 'XDG_CONFIG_HOME':str(root/'config'), 'XDG_CACHE_HOME':str(root/'cache')}
        async def start():
            return await Driver.start(options.driver, options.codex, root, env, options={'state_dir':str(root/'state')})
        client = await start()
        async def op(**operation):
            result = await client.op(operation)
            assert 'result' in result, (operation['op'],result.get('status'),result.get('error'))
            return result['result']
        try:
            parent = await op(op='start',params={'cwd':str(root),'ephemeral':False,'approvalPolicy':'never','sandbox':'read-only'})
            completed = await op(op='turn',thread=parent,input=[{'type':'text','text':'Return the deterministic fixture reply.'}])
            assert completed['events'][-1]['params']['turn']['status']=='completed'
            assert REPLY in json.dumps(completed)
            source = await op(op='read',thread=parent)
            path = Path(source['path']);path.relative_to(root)
            digest = hashlib.sha256(path.read_bytes()).digest()
            async def fork():
                return await op(op='fork',thread=parent,turn=completed['turn'],params={'cwd':str(root),'ephemeral':False,'deferGoalContinuation':True})
            child = await fork()
            assert (await client.op({'op':'adopt','thread':child,'session':'chat'}))['status']==404
            assert (await client.op({'op':'read','thread':child}))['error']=='native Ownership'
            await op(op='save',row={'id':'chat','backend':'codex','codex_thread_id':child,'session_id':child,'_fork_initializing':True,'private_fixture':'retain'})
            assert (await client.op({'op':'adopt','thread':child,'session':'chat'}))['status']==409
            await op(op='finish',session='chat')
            assert await op(op='adopt',thread=child,session='chat')
            assert (await op(op='ledger'))['pending']==[]
            assert REPLY in json.dumps(await op(op='read',thread=child))
            await client.close();client=await start()
            assert REPLY in json.dumps(await op(op='read',thread=child))
            # Simulate process exit after durable local commit but before
            # external-ledger acknowledgement; startup must preserve history.
            owned = await fork()
            await op(op='save',row={'id':'owned-before-crash','backend':'claude','codex_thread_id':owned})
            await client.close();client=await start()
            assert owned in (await op(op='ledger'))['startup']
            assert await op(op='preserve',thread=owned)
            assert REPLY in json.dumps(await op(op='read',thread=owned))
            orphan = await fork()
            await client.close();client=await start()
            pending = await op(op='ledger')
            assert pending['pending']==pending['startup']==[orphan]
            wrong = await client.op({'op':'recover','thread':orphan,'binding':{'binding':'a'*64,'credential_id':'wrong-original-scope'}})
            assert wrong['status']==409
            assert (await op(op='ledger'))['pending']==[orphan]
            assert await op(op='recover',thread=orphan)=='Resolved'
            assert (await op(op='ledger'))['pending']==[]
            rejected = await client.op({'op':'read','thread':orphan})
            assert rejected['error']=='native Rejected'
            assert REPLY in json.dumps(await op(op='read',thread=owned))
            assert REPLY in json.dumps(await op(op='read',thread=child))
            # Exit after a positive SDK deletion but before durable ledger ack.
            # A fresh recovery process must reconcile exact native absence.
            deleted_before_ack = await fork()
            await op(op='delete_before_ack',thread=deleted_before_ack)
            assert (await op(op='ledger'))['pending']==[deleted_before_ack]
            await client.close();client=await start()
            assert await op(op='recover',thread=deleted_before_ack)=='Resolved'
            assert (await op(op='ledger'))['pending']==[]
            assert hashlib.sha256(path.read_bytes()).digest()==digest
            snapshot = json.loads((root/'state/sessions.json').read_text())
            assert snapshot['chat']['private_fixture']=='retain'
            assert snapshot['chat']['codex_thread_id']==child
            print(json.dumps({'surface':'real isolated Codex CLI + Rust session/fork application service; model stub',
                              'native_turn_completed':True,'staged_adoption_rejected':True,'committed_handoff_survives_restart':True,
                              'commit_before_ack_crash_preserves_history':True,'wrong_recovery_scope_rejected':True,
                              'unowned_startup_fork_retired':True,'sdk_delete_before_ack_exit_reconciled':True,'owned_history_and_parent_bytes_preserved':True,
                              'desktop_api_full_policy_or_live_model_acceptance':False}))
        finally:
            await client.close()


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver',type=Path,required=True)
    parser.add_argument('--codex',type=Path,required=True)
    asyncio.run(exercise(parser.parse_args()))
