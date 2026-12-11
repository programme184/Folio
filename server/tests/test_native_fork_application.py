"""Rust application/registry effects over real pipes; synthetic SDK peer only."""
import json
import os
from pathlib import Path
import tempfile
import unittest

from server.tests.manual_native_codex_transport import Driver

DRIVER=os.environ.get('AGENTSDOCK_NATIVE_EXECUTION_DRIVER')
PEER=os.environ.get('AGENTSDOCK_NATIVE_CODEX_FIXTURE')


@unittest.skipUnless(DRIVER and PEER,'native execution/SDK fixture drivers not built')
class NativeForkApplicationTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        temporary=tempfile.TemporaryDirectory(prefix='native-application-pipes-')
        self.addCleanup(temporary.cleanup)
        self.root=Path(temporary.name)
        self.state=self.root/'state'
        self.client=None
        self.addAsyncCleanup(self.stop)
        await self.start()

    async def start(self):
        self.client=await Driver.start(Path(DRIVER),Path(PEER),self.root,
                                       {'HOME':str(self.root),'PATH':'/nonexistent','AGENTSDOCK_CODEX_RPC_FIXTURE':'1'},
                                       options={'state_dir':str(self.state)})

    async def stop(self):
        if self.client is not None:
            await self.client.close()
            self.client=None

    async def op(self,**operation):
        result=await self.client.op(operation)
        self.assertIn('result',result)
        return result['result']

    async def fork(self):
        parent=await self.op(op='start',params={'cwd':str(self.root),'ephemeral':False})
        return await self.op(op='fork',thread=parent,params={'cwd':str(self.root),'ephemeral':False})

    async def test_only_durable_final_ownership_can_release_native_thread_fence(self):
        child=await self.fork()
        self.assertEqual((await self.client.op({'op':'adopt','session':'chat','thread':child}))['status'],404)
        await self.op(op='save',row={'id':'chat','backend':'codex','session_id':child,'_fork_initializing':True,'future':{'v':2**110}})
        self.assertEqual((await self.client.op({'op':'adopt','session':'chat','thread':child}))['status'],409)
        self.assertEqual((await self.op(op='ledger'))['pending'],[child])
        await self.op(op='finish',session='chat')
        self.assertTrue(await self.op(op='adopt',session='chat',thread=child))
        self.assertEqual((await self.op(op='ledger'))['pending'],[])
        row=json.loads((self.state/'sessions.json').read_text())['chat']
        self.assertNotIn('_fork_initializing',row)
        self.assertEqual(row['future'],{'v':2**110})
        self.assertEqual((await self.op(op='read',thread=child))['id'],child)

    async def test_saved_parked_reference_survives_commit_before_ack_process_exit(self):
        child=await self.fork()
        await self.op(op='save',row={'id':'parked','backend':'claude','codex_thread_id':child})
        await self.stop()
        await self.start()
        self.assertEqual((await self.op(op='ledger'))['startup'],[child])
        self.assertTrue(await self.op(op='preserve',thread=child))
        self.assertEqual((await self.op(op='ledger'))['pending'],[])
        row=json.loads((self.state/'sessions.json').read_text())['parked']
        self.assertEqual(row['codex_thread_id'],child)

    async def test_recovery_only_consumes_startup_orphan_under_its_original_binding(self):
        child=await self.fork()
        self.assertEqual((await self.client.op({'op':'recover','thread':child}))['status'],409)
        self.assertEqual((await self.op(op='ledger'))['pending'],[child])
        await self.stop()
        await self.start()
        wrong={'binding':'a'*64,'credential_id':'wrong-archived-scope'}
        self.assertEqual((await self.client.op({'op':'recover','thread':child,'binding':wrong}))['status'],409)
        self.assertEqual((await self.op(op='ledger'))['pending'],[child])
        self.assertEqual(await self.op(op='recover',thread=child),'Resolved')
        self.assertEqual((await self.op(op='ledger'))['pending'],[])
        self.assertEqual(await self.op(op='recover',thread=child),'AlreadyResolved')
