"""Manager lifecycle over real stdio/storage; deterministic SDK peer, no UI."""
import asyncio
import json
import os
from pathlib import Path
import tempfile
import unittest
import codex_provider as provider

from server.tests.manual_native_codex_transport import Driver

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_MANAGER_DRIVER')
FIXTURE = os.environ.get('AGENTSDOCK_NATIVE_CODEX_FIXTURE')


@unittest.skipUnless(DRIVER and FIXTURE, 'native manager driver/peer not built')
class NativeManagerTests(unittest.IsolatedAsyncioTestCase):
    async def test_creation_outlives_waiter_loss_and_shutdown_joins_publication(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            gate, entered, completed = (root/name for name in ('config.fifo','config-entered','config-completed'))
            os.mkfifo(gate, 0o600)
            client = await self.start(root, environment={
                'AGENTSDOCK_CODEX_RPC_CONFIG_GATE':str(gate),
                'AGENTSDOCK_CODEX_RPC_CONFIG_ENTERED':str(entered),
                'AGENTSDOCK_CODEX_RPC_CONFIG_COMPLETED':str(completed)})
            await self.seed(client)
            marker = root/'published.json'
            await client.op({'op':'begin_thread_work','name':'creation','marker':str(marker)})
            for _ in range(100):
                if entered.exists(): break
                await asyncio.sleep(.01)
            self.assertTrue(entered.exists())
            self.assertTrue(json.loads((root/'sessions.json').read_text())['chat']['_codex_creation_pending'])
            await client.op({'op':'drop_owned','name':'creation'})
            await client.op({'op':'begin_close'})
            def release():
                with gate.open('wb', buffering=0) as stream: stream.write(b'1')
            await asyncio.to_thread(release)
            self.assertIn('result', await client.op({'op':'manager_close'}))
            self.assertTrue(completed.exists())
            published = json.loads(marker.read_text())
            self.assertFalse(published['pending'])
            row = json.loads((root/'sessions.json').read_text())['chat']
            self.assertEqual(row['session_id'], published['thread'])
            self.assertNotIn('_codex_creation_pending', row)

    async def test_application_thread_creation_publishes_before_callback_and_reuses_identity(self):
        for custom in (False, True):
            with self.subTest(custom=custom), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                fields = {}
                canonical = {'binding': None, 'credential_id': None}
                if custom:
                    private = provider.ProviderStore(root/'admin/codex-provider')
                    private.save({'base_url':'https://created.example.invalid/v1','api_key':'synthetic-created-key','model':'model'})
                    selected = private.selection(include_revision=True)
                    fields = {'codex_provider':'custom','codex_provider_binding':provider.legacy_binding(selected),
                              'codex_provider_revision':selected['credential_id']}
                    canonical = {'binding':provider.binding(selected),'credential_id':selected['credential_id']}
                client = await self.start(root)
                await self.seed(client, **fields)
                marker = root/'created-receipt.json'
                self.assertIn('result', await client.op({'op':'begin_thread_work','name':'first','marker':str(marker),'gated':True}))
                for _ in range(100):
                    if marker.exists(): break
                    await asyncio.sleep(.01)
                self.assertTrue(marker.exists())
                created = json.loads(marker.read_text())
                self.assertFalse(created['pending'])
                self.assertEqual(created['binding'], canonical)
                durable = json.loads((root/'sessions.json').read_text())['chat']
                self.assertEqual(durable['session_id'], created['thread'])
                self.assertTrue(durable['backend_locked'])
                self.assertNotIn('_codex_creation_pending', durable)
                await client.op({'op':'drop_owned','name':'first'})
                await client.op({'op':'begin_thread_work','name':'second'})
                repeated = (await client.op({'op':'finish_owned','name':'second'}))['result']
                self.assertEqual(repeated, created)
                await client.op({'op':'release_owned','name':'first'})
                await self.acquire(client)
                calls = (await client.op({'method':'fixture/calls'}))['result']['calls']
                self.assertEqual(sum(call['method']=='thread/start' for call in calls), 1)
                await client.close()
                restarted = await self.start(root, preserve_sessions=True)
                # This deterministic peer has no persisted native provider
                # snapshot. Fail closed rather than invent a new native chat.
                reopened = await restarted.op({'op':'begin_thread_work','name':'reopened'})
                self.assertEqual(reopened['error']['status'], 409)
                self.assertEqual(json.loads((root/'sessions.json').read_text())['chat']['session_id'], created['thread'])

    async def test_creation_rejection_is_retryable_but_unknown_receipt_is_fenced_after_restart(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.start(root)
            await self.seed(client)
            await self.acquire(client)
            await client.op({'method':'fixture/configure','params':{'method':'thread/start',
                'plan':{'error':{'code':-32602,'message':'synthetic rejection'}}}})
            await client.op({'op':'begin_thread_work','name':'rejected'})
            self.assertEqual((await client.op({'op':'finish_owned','name':'rejected'}))['error']['status'],503)
            self.assertNotIn('_codex_creation_pending', json.loads((root/'sessions.json').read_text())['chat'])
            await client.op({'method':'fixture/configure','params':{'method':'thread/start','plan':{'result':{}}}})
            await client.op({'op':'begin_thread_work','name':'unknown'})
            self.assertEqual((await client.op({'op':'finish_owned','name':'unknown'}))['error']['status'],503)
            self.assertTrue(json.loads((root/'sessions.json').read_text())['chat']['_codex_creation_pending'])
            await client.op({'op':'begin_thread_work','name':'retry'})
            self.assertEqual((await client.op({'op':'finish_owned','name':'retry'}))['error']['status'],409)
            calls = (await client.op({'method':'fixture/calls'}))['result']['calls']
            self.assertEqual(sum(call['method']=='thread/start' for call in calls), 2)
            await client.close()
            restarted = await self.start(root, preserve_sessions=True)
            await restarted.op({'op':'begin_thread_work','name':'restarted'})
            self.assertEqual((await restarted.op({'op':'finish_owned','name':'restarted'}))['error']['status'],409)
            await self.acquire(restarted)
            calls = (await restarted.op({'method':'fixture/calls'}))['result']['calls']
            self.assertFalse(any(call['method']=='thread/start' for call in calls))

    async def test_owned_thread_creation_can_acknowledge_after_forget_without_new_admission(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            private=provider.ProviderStore(root/'admin/codex-provider')
            private.save({'base_url':'https://creation.example.invalid/v1','api_key':'synthetic-create-key','model':'model'})
            selected=private.selection(include_revision=True)
            fields={'codex_provider':'custom','codex_provider_binding':provider.binding(selected),
                    'codex_provider_revision':selected['credential_id']}
            client=await self.start(root)
            await self.seed(client,**fields)
            generation=(await self.acquire(client))['result']['generation']
            thread=(await client.op({'op':'start_thread','name':'caller'}))['result']
            await client.op({'op':'forget'})
            self.assertIn('result',await client.op({'op':'bind_created','name':'caller','thread':thread}))
            self.assertEqual((await client.op({'op':'generation','name':'caller'}))['result'],generation)
            await self.seed(client,'new-owner',**fields)
            self.assertEqual((await self.acquire(client,'new-owner','new'))['error']['status'],409)
            self.assertIn('result',await client.op({'name':'caller','method':'echo','params':{'threadId':thread}}))

    async def test_production_generation_persists_forks_and_freezes_legacy_alias_scope(self):
        for custom in (False,True):
            with self.subTest(custom=custom),tempfile.TemporaryDirectory() as directory:
                root=Path(directory)
                fields={}
                canonical={'binding':None,'credential_id':None}
                if custom:
                    private=provider.ProviderStore(root/'admin/codex-provider')
                    private.save({'base_url':'https://fork.example.invalid/v1','api_key':'synthetic-fork-key','model':'model'})
                    selected=private.selection(include_revision=True)
                    fields={'codex_provider':'custom','codex_provider_binding':provider.legacy_binding(selected),
                            'codex_provider_revision':selected['credential_id']}
                    canonical={'binding':provider.binding(selected),'credential_id':selected['credential_id']}
                client=await self.start(root)
                await self.seed(client,**fields)
                self.assertIn('result',await self.acquire(client))
                parent=(await client.op({'op':'start_thread','name':'caller'}))['result']
                self.assertIn('result',await client.op({'op':'bind_created','name':'caller','thread':parent}))
                child=(await client.op({'op':'fork_thread','name':'caller','thread':parent}))['result']
                self.assertTrue(child['pending'])
                self.assertEqual(child['binding'],canonical)
                # No application child record has adopted this receipt yet.
                self.assertIn('error',await client.op({'op':'resume_thread','name':'caller','thread':child['thread']}))
                if custom:
                    await client.op({'op':'forget'})
                    second=(await client.op({'op':'fork_thread','name':'caller','thread':parent}))['result']
                    self.assertTrue(second['pending'])
                    self.assertEqual(second['binding'],canonical)

    def setUp(self):
        # Match the private-state contract without depending on shell defaults.
        previous = os.umask(0o077)
        self.addCleanup(os.umask, previous)

    async def start(self, root, **options):
        (root / '.native-manager-fixture').touch(mode=0o600)
        if not options.pop('preserve_sessions', False):
            (root / 'sessions.json').write_text('{}')
        environment = {'PATH':'/nonexistent', 'HOME':str(root), 'AGENTSDOCK_CODEX_RPC_FIXTURE':'1'}
        environment.update(options.pop('environment', {}))
        client = await Driver.start(Path(DRIVER), Path(FIXTURE), root, environment,
            options={'state':str(root), 'rollout_root':str(root / 'sessions'),
                     'archived_rollout_root':str(root / 'archived_sessions'), 'timeout_ms':500, **options})
        self.addAsyncCleanup(client.close)
        return client

    async def seed(self, client, id='chat', **fields):
        await client.op({'op':'seed', 'row':{'id':id,'backend':'codex',**fields}})

    async def acquire(self, client, id='chat', name='caller', kind='request'):
        return await client.op({'op':'acquire','id':id,'name':name,'kind':kind})

    async def settled(self, client, state, name='pending'):
        result = (await client.op({'op':'pending_state','name':name}))['result']
        for _ in range(8):
            if result['state'] == state: return result
            result = (await client.op({'op':'pending_changed','name':name}))['result']
        self.fail(result)

    async def test_concurrent_first_borrowers_share_one_owned_sdk_and_shutdown_fences_clones(self):
        with tempfile.TemporaryDirectory() as directory:
            client = await self.start(Path(directory))
            for id in ('chat','other'): await self.seed(client,id)
            await client.op({'op':'begin_acquire','id':'chat','name':'a'})
            await client.op({'op':'begin_acquire','id':'other','name':'b'})
            a = await client.op({'op':'finish_acquire','name':'a'})
            b = await client.op({'op':'finish_acquire','name':'b'})
            self.assertEqual(a,b)
            self.assertIn('result',await client.op({'name':'a','method':'echo','params':{'threadId':'a'}}))
            self.assertIn('result',await client.op({'op':'manager_close'}))
            self.assertEqual((await self.acquire(client))['error']['status'],503)

    async def test_verified_canonical_legacy_and_unpinned_aliases_share_without_revocation_bypass(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            private=provider.ProviderStore(root / 'admin/codex-provider')
            private.save({'base_url':'https://alias.example.invalid/v1','api_key':'synthetic-alias-key','model':'model-a'})
            selected=private.selection(include_revision=True)
            client=await self.start(root)
            generations=[]
            for index,(binding,revision) in enumerate((
                (provider.binding(selected),selected['credential_id']),
                (provider.legacy_binding(selected),selected['credential_id']),
                (provider.binding(selected),None),(provider.legacy_binding(selected),None))):
                id='alias-'+str(index)
                await self.seed(client,id,codex_provider='custom',codex_provider_binding=binding,codex_provider_revision=revision)
                result=await self.acquire(client,id,id)
                self.assertIn('result',result)
                generations.append(result['result']['generation'])
            self.assertEqual(len(set(generations)),1)
            await client.op({'op':'forget'})
            await self.seed(client,'new-owner',codex_provider='custom',codex_provider_binding=provider.binding(selected),codex_provider_revision=selected['credential_id'])
            self.assertEqual((await self.acquire(client,'new-owner','new'))['error']['status'],409)
            self.assertIn('result',await client.op({'name':'alias-0','method':'echo','params':{}}))

    async def test_changed_key_or_model_under_same_revision_cannot_reuse_cached_authentication(self):
        for field in ('api_key','model'):
            with self.subTest(field=field),tempfile.TemporaryDirectory() as directory:
                root=Path(directory)
                private=provider.ProviderStore(root / 'admin/codex-provider')
                private.save({'base_url':'https://cache.example.invalid/v1','api_key':'synthetic-original-key','model':'model-a'})
                selected=private.selection(include_revision=True)
                client=await self.start(root)
                fields={'codex_provider':'custom','codex_provider_binding':provider.binding(selected),'codex_provider_revision':selected['credential_id']}
                await self.seed(client,**fields)
                original=(await self.acquire(client))['result']['generation']
                path=root / 'admin/codex-provider' / ('settings.json' if field=='model' else 'credential-'+selected['credential_id']+'.json')
                record=json.loads(path.read_bytes());record[field]='different-synthetic-value';path.write_text(json.dumps(record))
                await self.seed(client,'new',**fields)
                replacement=await self.acquire(client,'new','new')
                self.assertNotEqual(replacement['result']['generation'],original)
                self.assertIn('result',await client.op({'method':'echo','params':{}}))

    async def test_pending_retries_on_lease_settlement_and_keeps_unrelated_owner(self):
        with tempfile.TemporaryDirectory() as directory:
            client = await self.start(Path(directory))
            await self.seed(client, model='old', _codex_provider_pending={'model':'new'})
            await self.seed(client,'other')
            source = (await self.acquire(client))['result']['generation']
            self.assertEqual((await self.acquire(client,'other','other'))['result']['generation'],source)
            await client.op({'op':'schedule','name':'pending'})
            blocked = await self.settled(client,'failed')
            self.assertEqual(blocked['status'],409)
            await client.op({'op':'unlease'})
            self.assertEqual((await self.settled(client,'applied'))['value'],{'applied':True,'id':'chat'})
            rows = (await client.op({'op':'sessions'}))['result']
            self.assertEqual(rows['chat']['model'],'new')
            self.assertNotIn('_codex_provider_pending',rows['chat'])
            self.assertIn('result',await client.op({'name':'other','method':'echo','params':{}}))
            replacement = await self.acquire(client)
            self.assertNotEqual(replacement['result']['generation'],source)

    async def test_no_pending_intent_finishes_without_an_idle_timer(self):
        with tempfile.TemporaryDirectory() as directory:
            client = await self.start(Path(directory))
            await self.seed(client)
            await client.op({'op':'schedule','name':'pending'})
            self.assertEqual((await self.settled(client,'unchanged'))['value'],{'applied':False})

    async def test_owned_turn_callback_keeps_lease_after_waiter_loss(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            client=await self.start(root)
            await self.seed(client)
            marker=root / 'owned-result'
            await client.op({'op':'begin_owned','name':'turn','marker':str(marker)})
            await client.op({'op':'drop_owned','name':'turn'})
            await client.op({'op':'release_owned','name':'turn'})
            for _ in range(300):
                if marker.exists(): break
                await asyncio.sleep(.01)
            else: self.fail('admitted native callback stopped with its waiter')
            self.assertEqual(marker.read_text(),'1')
            self.assertIn('result',await client.op({'op':'manager_close'}))

    async def test_shutdown_joins_already_admitted_owned_callback(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            client=await self.start(root)
            await self.seed(client)
            marker=root / 'owned-shutdown-result'
            await client.op({'op':'begin_owned','name':'turn','marker':str(marker)})
            await client.op({'op':'begin_close'})
            await client.op({'op':'drop_owned','name':'turn'})
            await client.op({'op':'release_owned','name':'turn'})
            self.assertIn('result',await client.op({'op':'manager_close'}))
            self.assertEqual(marker.read_text(),'1')

    async def test_unpinned_custom_and_changed_native_identity_never_use_normal_fallback(self):
        with tempfile.TemporaryDirectory() as directory:
            client = await self.start(Path(directory))
            await self.seed(client,codex_provider='custom')
            self.assertEqual((await self.acquire(client))['error']['status'],409)
            await self.seed(client,codex_provider='default')
            self.assertIn('result',await self.acquire(client))
            await self.seed(client,session_id='foreign-native-thread')
            self.assertEqual((await self.acquire(client,'chat','late'))['error']['status'],409)

    async def test_duplicate_durable_native_roots_are_rejected_before_sdk_start(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);pidfile=root / 'sdk.pid'
            client=await self.start(root,environment={'AGENTSDOCK_CODEX_RPC_PID_FILE':str(pidfile)})
            for id in ('chat','alias'):
                await self.seed(client,id,session_id='shared-native-thread')
            self.assertEqual((await self.acquire(client))['error']['status'],409)
            self.assertFalse(pidfile.exists())

    async def test_cancelled_startup_stays_owned_and_close_joins_the_exact_child(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory); pidfile=root / 'sdk.pid'
            client = await self.start(root, initialize={'fixture':'hang'}, timeout_ms=800,
                environment={'AGENTSDOCK_CODEX_RPC_PID_FILE':str(pidfile)})
            await self.seed(client)
            await client.op({'op':'begin_acquire'})
            for _ in range(100):
                if pidfile.exists(): break
                await asyncio.sleep(.005)
            else: self.fail('owned SDK startup did not reach its real process')
            pid=int(pidfile.read_text()); os.kill(pid,0)
            await client.op({'op':'abort_acquire'})
            await client.op({'op':'begin_close'})
            await client.op({'op':'drop_close'})
            self.assertEqual((await self.acquire(client))['error']['status'],503)
            await client.op({'op':'manager_close'})
            with self.assertRaises(ProcessLookupError): os.kill(pid,0)

    async def test_forget_during_sdk_startup_refuses_the_new_owner_after_initialization(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);pidfile=root / 'sdk.pid';gate=root / 'initialize.fifo'
            os.mkfifo(gate,0o600)
            private=provider.ProviderStore(root / 'admin/codex-provider')
            private.save({'base_url':'https://startup.example.invalid/v1','api_key':'synthetic-startup-key','model':'model-a'})
            selected=private.selection(include_revision=True)
            client=await self.start(root,initialize={'fixture':'gate','gate':str(gate)},timeout_ms=3000,
                environment={'AGENTSDOCK_CODEX_RPC_PID_FILE':str(pidfile)})
            await self.seed(client,codex_provider='custom',codex_provider_revision=selected['credential_id'],codex_provider_binding=provider.binding(selected))
            await client.op({'op':'begin_acquire'})
            for _ in range(100):
                if pidfile.exists():break
                await asyncio.sleep(.005)
            else:self.fail('configured SDK did not enter initialization')
            await client.op({'op':'forget'})
            def release():
                with gate.open('wb',buffering=0) as stream:stream.write(b'1')
            await asyncio.to_thread(release)
            self.assertEqual((await client.op({'op':'finish_acquire'}))['error']['status'],409)
            pid=int(pidfile.read_text())
            await client.op({'op':'begin_retire'})
            await client.op({'op':'drop_retire'})
            # The manager must finish eviction without a waiter or shutdown.
            for _ in range(300):
                try: os.kill(pid,0)
                except ProcessLookupError: break
                await asyncio.sleep(.01)
            else: self.fail('cancelled retirement left the SDK process alive')
            self.assertEqual((await client.op({'op':'retire'}))['result'],0)

    async def test_metadata_failure_notifications_do_not_create_a_retry_loop(self):
        with tempfile.TemporaryDirectory() as directory:
            client = await self.start(Path(directory))
            threads={}
            for id in ('chat','other'):
                await self.seed(client,id)
                await self.acquire(client,id,id)
                threads[id]=(await client.op({'op':'start_thread','name':id}))['result']
                await client.op({'op':'bind_created','name':id,'id':id,'thread':threads[id]})
            await self.seed(client,session_id=threads['chat'],model='old',_codex_provider_pending={'model':'new'})
            for _ in range(5):
                await client.op({'name':'other','method':'fixture/configure','params':{
                    'threadId':threads['other'],'method':'thread/goal/get',
                    'plan':{'error':{'code':-32044,'message':'unavailable'},'events':[{
                        'method':'thread/status/changed','params':{'threadId':threads['chat'],'status':{'type':'idle'}}}]}}})
            await client.op({'op':'schedule','name':'pending'})
            await self.settled(client,'failed')
            await client.op({'op':'unlease','name':'chat'})
            deferred=await self.settled(client,'deferred')
            self.assertEqual(deferred['value']['reason'],'goal_state_unavailable')
            async def calls():
                return (await client.op({'name':'other','method':'fixture/calls','params':{'threadId':threads['other']}}))['result']['calls']
            before=await calls()
            await asyncio.sleep(.15)  # Fixture observation window, no production retry timer.
            self.assertEqual(await calls(),before)
            self.assertEqual(sum(call['method']=='thread/goal/get' for call in before),1)
