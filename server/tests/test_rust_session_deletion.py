"""Deletion pairing and filesystem contracts; public/runtime teardown is tested
separately through the real app. No live provider retirement is asserted here.
"""
import asyncio
import copy
import json
import os
import random
from pathlib import Path
import tempfile
import unittest
from unittest.mock import AsyncMock, Mock, patch

import agent_server as server


def route(index, target, *, pair=1, reverse=2):
    return {'route_id':'route_'+str(index)*32,'revision':'rev_'+'a'*32,'alias':'peer'+str(index),
            'target_session_id':target,'actions':['instruction','request_reply'],
            'pair_id':'pair_'+str(pair)*32,'paired_route_id':'route_'+str(reverse)*32,
            'created_at':'2026-12-12T00:00:00Z','updated_at':'2026-12-12T00:00:00Z'}


@unittest.skipUnless(os.environ.get('AGENTSDOCK_RUST_SESSIONS') == '1', 'native sessions disabled')
class RustSessionDeletionTests(unittest.IsolatedAsyncioTestCase):
    def test_missing_cleanup_capability_rejects_opt_in_before_installing_wrappers(self):
        import native_sessions
        import _agentsdock_journal_scan as native
        functions=(server.SessionStore.load,server.SessionStore.create,server.SessionStore.update,
                   server.normalized_provider_cross_chat_routes,server.delete_session_owned_file_records)
        operations=[name for name in native.session_model_operations() if not name.startswith('cleanup_session_')]
        with patch.object(native,'session_model_operations',return_value=operations):
            with self.assertRaisesRegex(ImportError,'cleanup_session_'):
                native_sessions.install(dict(vars(server)))
        current=(server.SessionStore.load,server.SessionStore.create,server.SessionStore.update,
                 server.normalized_provider_cross_chat_routes,server.delete_session_owned_file_records)
        self.assertTrue(all(a is b for a,b in zip(functions,current)))

    def test_route_projection_matches_host_coercion_order_dedup_and_bad_legacy_state(self):
        generator=random.Random(19)
        for _ in range(80):
            rows=[]
            for index in range(8):
                row=route(index+1,'peer'+str(index),pair=index+1,reverse=(index+1)%9+1)
                key=generator.choice(['alias','actions','pair_id','route_id','revision','target_session_id','paired_route_id','reciprocal_origin_effect_id','created_at'])
                row[key]=generator.choice([None,'',False,7,{},['instruction'],['request_reply','instruction'],['instruction','instruction'],'bad','route_'+'a'*32])
                rows.extend([row,copy.deepcopy(row)])
            method=server.normalized_provider_cross_chat_routes
            self.assertEqual(method.__wrapped__(rows),method(rows))

    def compare_pairs(self, peers, deleted):
        outcomes=[]
        for index in range(2):
            records=copy.deepcopy(peers)
            with patch.object(server,'now_iso',return_value='2026-12-12T00:01:00Z'),patch.object(server.uuid,'uuid4',return_value=Mock(hex='f'*32)):
                method=server.retire_deleted_provider_cross_chat_pairs
                if index==0:method=method.__wrapped__
                try:outcome=('ok',method(records,'deleted',deleted))
                except server.HTTPException as exc:outcome=('error',exc.status_code,exc.detail)
            outcomes.append((outcome,records))
        self.assertEqual(outcomes[0],outcomes[1])
        return outcomes[1]

    def test_exact_reciprocal_pair_and_pending_stored_routes_match(self):
        deleted={'provider_cross_chat_routes':[route(1,'peer')]}
        peer={'id':'peer','provider_cross_chat_routes':[route(2,'deleted',reverse=1)],
              'provider_cross_chat_route_audit':[], '_private_future':{'retain':[1,2]}}
        outcome,records=self.compare_pairs({'peer':peer},deleted)
        self.assertEqual(records['peer']['provider_cross_chat_routes'],[])
        self.assertEqual(records['peer']['_revoked_provider_cross_chat_route_ids'],['route_'+'2'*32])
        self.assertEqual(records['peer']['provider_cross_chat_route_audit'][0]['event'],'deleted')
        self.assertEqual(outcome[0],'ok')
        for key,value in [('pair_id','pair_'+'9'*32),('paired_route_id','route_'+'9'*32),('target_session_id','other')]:
            changed=copy.deepcopy(peer);changed['provider_cross_chat_routes'][0][key]=value
            self.compare_pairs({'peer':changed},deleted)

    def test_bad_revocation_journal_blocks_all_changes_before_partial_retirement(self):
        deleted={'provider_cross_chat_routes':[route(1,'first'),route(3,'second',pair=3,reverse=4)]}
        peers={'first':{'provider_cross_chat_routes':[route(2,'deleted',reverse=1)]},
               'second':{'provider_cross_chat_routes':[route(4,'deleted',pair=3,reverse=3)]}}
        for invalid in (None,{},['invalid'],[7],['route_'+'A'*32]):
            peers['second']['_revoked_provider_cross_chat_route_ids']=invalid
            outcome,records=self.compare_pairs(peers,deleted)
            self.assertEqual(outcome[:2],('error',503));self.assertEqual(records,peers)

    def test_unrelated_corrupt_journal_does_not_block_deletion(self):
        self.compare_pairs({'peer':{'provider_cross_chat_routes':[],'_revoked_provider_cross_chat_route_ids':None}},None)

    async def test_failed_delete_save_restores_pair_authority_and_preserves_owned_data(self):
        store=server.SessionStore()
        deleted={'id':'deleted','provider_cross_chat_routes':[route(1,'peer')]}
        peer={'id':'peer','provider_cross_chat_routes':[route(2,'deleted',reverse=1)],'provider_cross_chat_route_audit':[]}
        store.sessions={'deleted':deleted,'peer':peer}
        before=copy.deepcopy(store.sessions)
        store.save=AsyncMock(side_effect=[OSError('synthetic failed delete'),None])
        ports={'delete_session_owned_file_records':Mock(),'delete_session_local_roots':Mock(),'forget_event_seq':AsyncMock()}
        with patch.multiple(server,**ports):
            with self.assertRaises(OSError):await store.delete('deleted')
            self.assertEqual(store.sessions,before)
            self.assertIs(store.sessions['deleted'],deleted)
            ports['delete_session_owned_file_records'].assert_not_called()
            ports['delete_session_local_roots'].assert_not_called()
            ports['forget_event_seq'].assert_not_awaited()

    async def test_cancelled_delete_joins_committed_native_cleanup(self):
        store=server.SessionStore();store.sessions={'deleted':{'id':'deleted'}}
        entered=asyncio.Event();release=asyncio.Event()
        async def save(**_):entered.set();await release.wait()
        store.save=save
        ports={'delete_session_owned_file_records':Mock(),'delete_session_local_roots':Mock(),'forget_event_seq':AsyncMock()}
        with patch.multiple(server,**ports):
            task=asyncio.create_task(store.delete('deleted'));await entered.wait();task.cancel();release.set()
            with self.assertRaises(asyncio.CancelledError):await task
            self.assertNotIn('deleted',store.sessions)
            ports['delete_session_owned_file_records'].assert_called_once_with('deleted')
            ports['delete_session_local_roots'].assert_called_once_with('deleted')
            ports['forget_event_seq'].assert_awaited_once_with('deleted')

    def test_real_native_owned_files_and_local_roots_preserve_other_chats_and_symlink_targets(self):
        with tempfile.TemporaryDirectory(prefix='native-cleanup-') as directory:
            root=Path(directory);files=root/'files';files.mkdir(mode=0o700)
            for key,metadata in [('owned',{'session_id':' deleted '}),('other',{'session_id':'peer'}),('ownerless',{}),('corrupt',None)]:
                entry=files/key;entry.mkdir(mode=0o700);(entry/'body').write_text(key)
                (entry/'meta.json').write_text(json.dumps(metadata) if metadata is not None else '{corrupt')
            outside=root/'outside';outside.mkdir();sentinel=outside/'keep';sentinel.write_text('preserve')
            (files/'linked').symlink_to(outside,target_is_directory=True)
            (files/'owned'/'external-link').symlink_to(outside,target_is_directory=True)
            session_parent=root/'sessions';diff_parent=root/'diffs'
            for parent in (session_parent,diff_parent):
                parent.mkdir(mode=0o700)
                for key in ('deleted','peer'):(parent/key).mkdir();(parent/key/'data').write_text(key)
            with patch.multiple(server,FILES_ROOT=files,session_dir=lambda sid:session_parent/sid,code_diffs_dir=lambda sid:diff_parent/sid):
                self.assertEqual(server.delete_session_owned_file_records('deleted'),1)
                server.delete_session_local_roots('deleted')
                self.assertEqual(server.delete_session_owned_file_records('deleted'),0)
            self.assertEqual(sentinel.read_text(),'preserve');self.assertTrue((files/'linked').is_symlink())
            self.assertEqual({p.name for p in files.iterdir()},{'other','ownerless','corrupt','linked'})
            self.assertFalse((session_parent/'deleted').exists());self.assertFalse((diff_parent/'deleted').exists())
            self.assertTrue((session_parent/'peer/data').exists());self.assertTrue((diff_parent/'peer/data').exists())
