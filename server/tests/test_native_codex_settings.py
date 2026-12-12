"""Native private settings transactions, legacy readers and real process crashes."""
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import unittest
from fastapi import HTTPException
import codex_provider as provider
from native_transaction_guard import require_recovered_sessions

DRIVER=os.environ.get('AGENTSDOCK_NATIVE_CREDENTIAL_DRIVER')
OLD={'base_url':'https://old.example.invalid/v1','model':'old-model','api_key':'old-native-settings-synthetic-key'}
NEW={'base_url':'https://new.example.invalid/v1','model':'new-model','api_key':'new-native-settings-synthetic-key'}
MARKER='provider-settings-transaction.json'


@unittest.skipUnless(DRIVER,'native credential/settings driver not built')
class NativeCodexSettingsTests(unittest.TestCase):
    def setUp(self):
        temporary=tempfile.TemporaryDirectory(prefix='native-provider-settings-')
        self.addCleanup(temporary.cleanup)
        self.root=Path(temporary.name)
        self.store=provider.ProviderStore(self.root/'admin/codex-provider')

    def native(self,*operations):
        result=subprocess.run([DRIVER],input=json.dumps({'state':str(self.root),'operations':operations})+'\n',
                              text=True,capture_output=True,timeout=10,env={'PATH':'/nonexistent'})
        self.assertEqual(result.returncode,0,result.stderr)
        for key in (OLD['api_key'],NEW['api_key']):self.assertNotIn(key,result.stdout)
        return json.loads(result.stdout)

    def save(self,selected,verified=False):
        result=self.native({'op':'save','selection':selected,'verified':verified})[0]
        self.assertIn('result',result)
        return result['result']

    def snapshot(self):
        return {path.name:path.read_bytes() for path in self.store.root.iterdir() if path.is_file() and not path.name.startswith('.agentsdock-private-')}

    def checkpoint(self,stage,operation,ordinal=1):
        process=subprocess.Popen([DRIVER],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,env={'PATH':'/nonexistent'})
        process.stdin.write(json.dumps({'state':str(self.root),'operations':[operation],'pause':stage,'ordinal':ordinal})+'\n');process.stdin.flush()
        self.assertTrue(select.select([process.stdout],[],[],10)[0],'checkpoint not reached')
        line=process.stdout.readline()
        if not line:self.fail('checkpoint process ended: '+process.stderr.read())
        self.assertEqual(json.loads(line),{'stage':stage})
        return process

    def finish(self,process,kill=False):
        try:
            if kill:process.kill()
            else:process.stdin.write('\n');process.stdin.flush()
            return process.communicate(timeout=10)
        finally:
            if process.poll() is None:process.kill();process.communicate(timeout=5)

    def seed(self):
        self.store.save(OLD)
        self.store._atomic(self.store._binding_name('legacy'),{'binding':provider.legacy_binding(OLD),'future':'retain'})
        self.store.record_thread('normal',None)
        self.store._atomic('unknown-future.json',{'future':2**110})
        return self.store.revision()

    def test_native_save_replace_reset_and_verified_restore_are_readable_by_python(self):
        original=self.save(OLD)
        self.assertEqual(self.store.selection(include_key=True),OLD)
        self.assertEqual(len(original),32)
        self.store._atomic(self.store._binding_name('legacy'),{'binding':provider.legacy_binding(OLD),'future':'retain'})
        replacement=self.save(NEW)
        self.assertNotEqual(original,replacement)
        old=self.store.for_thread('legacy',include_key=True)
        self.assertEqual((old['credential_id'],old['api_key']),(original,OLD['api_key']))
        self.assertEqual(self.store.thread_binding('legacy')['future'],'retain')
        self.assertEqual(self.store.selection(include_key=True),NEW)
        self.assertNotIn(NEW['api_key'],(self.store.root/'settings.json').read_text())
        self.assertTrue(self.native({'op':'reset'})[0]['result'])
        self.assertIsNone(self.store.selection())
        with self.assertRaises(HTTPException) as caught:self.store.for_thread('legacy',include_key=True)
        self.assertEqual(caught.exception.status_code,409)
        self.save(OLD)
        with self.assertRaises(HTTPException):self.store.for_thread('legacy',include_key=True)
        self.save(OLD,verified=True)
        self.assertEqual(self.store.for_thread('legacy',include_key=True)['api_key'],OLD['api_key'])
        for path in self.store.root.iterdir():
            if path.is_file():self.assertEqual(path.stat().st_mode&0o777,0o600)

    def test_legacy_current_credential_is_enriched_before_pointer_replacement(self):
        self.store.save(OLD);original=self.store.revision()
        meta=self.store._read('settings.json');meta.pop('connection_epoch')
        self.store._atomic('settings.json',meta)
        self.store._atomic('credential-'+original+'.json',{'api_key':OLD['api_key'],'binding':provider.legacy_binding(OLD)})
        self.store._atomic(self.store._binding_name('legacy'),{'binding':provider.legacy_binding(OLD)})
        self.save(NEW)
        retained=self.store.for_thread('legacy',include_key=True)
        self.assertEqual((retained['base_url'],retained['credential_id'],retained['api_key']),(OLD['base_url'],original,OLD['api_key']))
        self.assertEqual(self.store.thread_binding('legacy'),{'binding':provider.binding(OLD),'credential_id':original})

    def test_sigkill_before_decision_rolls_back_exact_bytes_after_decision_finishes_commit(self):
        for stage,ordinal,committed in [('Prepared',1,False),('Record',1,False),('Record',3,False),('Committed',1,True),('Pointer',1,True),('Retired',1,True)]:
            with self.subTest(stage=stage,ordinal=ordinal):
                # Keep every scenario in a fresh owned namespace.
                with tempfile.TemporaryDirectory(prefix='native-settings-kill-case-') as directory:
                    old_root,old_store=self.root,self.store
                    self.root=Path(directory);self.store=provider.ProviderStore(self.root/'admin/codex-provider')
                    try:
                        original=self.seed();before=self.snapshot()
                        process=self.checkpoint(stage,{'op':'save','selection':NEW},ordinal)
                        if stage!='Retired':
                            marker=self.root/'admin'/MARKER
                            self.assertEqual(marker.stat().st_mode&0o777,0o600)
                            with self.assertRaisesRegex(RuntimeError,'provider settings transaction'):require_recovered_sessions(self.root/'sessions.json')
                        self.finish(process,kill=True)
                        self.native({'op':'selection'})
                        self.assertFalse((self.root/'admin'/MARKER).exists())
                        if committed:
                            self.assertEqual(self.store.selection(include_key=True),NEW)
                            self.assertEqual(self.store.for_thread('legacy',include_key=True)['credential_id'],original)
                            self.assertEqual(self.store._read('unknown-future.json'),{'future':2**110})
                        else:self.assertEqual(self.snapshot(),before)
                        require_recovered_sessions(self.root/'sessions.json',sync_absence=True)
                    finally:self.root,self.store=old_root,old_store

    def test_forget_decision_revokes_both_current_and_retained_credentials_after_recovery(self):
        for stage,committed in [('Prepared',False),('Record',False),('Committed',True),('Pointer',True),('Retired',True)]:
            with self.subTest(stage=stage):
                original=self.seed()
                process=self.checkpoint(stage,{'op':'reset'})
                self.finish(process,kill=True)
                self.native({'op':'selection'})
                if committed:
                    self.assertIsNone(self.store.selection())
                    with self.assertRaises(HTTPException):self.store.selection(revision=original,include_key=True)
                else:self.assertEqual(self.store.selection(include_key=True),OLD)

    def test_retention_only_preserves_current_pointer_and_future_fields(self):
        original=self.seed();before=(self.store.root/'settings.json').read_bytes()
        retained=self.native({'op':'retain'})[0]['result']
        self.assertEqual(retained['credential_id'],original)
        self.assertEqual((self.store.root/'settings.json').read_bytes(),before)
        self.assertEqual(self.store.thread_binding('legacy')['credential_id'],original)
        self.assertEqual(self.store.thread_binding('legacy')['future'],'retain')

    def test_invalid_inputs_never_write_secrets_or_accept_a_client_verification_flag(self):
        self.seed();before=self.snapshot()
        for selected in ({**OLD,'api_key':'bad key'},{**OLD,'connection_verified':True},{**OLD,'base_url':'http://outside.invalid'},{**OLD,'model':''}):
            result=self.native({'op':'save','selection':selected})[0]
            self.assertEqual(result['status'],400)
            self.assertEqual(self.snapshot(),before)
            self.assertFalse((self.root/'admin'/MARKER).exists())

    def test_foreign_pointer_conflict_is_preserved_and_never_unlinks_the_selected_key(self):
        self.seed()
        process=self.checkpoint('Committed',{'op':'save','selection':NEW})
        self.store._atomic('settings.json',{'operator-conflict':True})
        foreign=(self.store.root/'settings.json').read_bytes()
        stdout,_=self.finish(process)
        self.assertEqual(json.loads(stdout)[0]['status'],503)
        marker=self.root/'admin'/MARKER;before=marker.read_bytes()
        failed=subprocess.run([DRIVER],input=json.dumps({'state':str(self.root),'operations':[]})+'\n',capture_output=True,text=True,timeout=10)
        self.assertNotEqual(failed.returncode,0)
        self.assertEqual(marker.read_bytes(),before)
        self.assertEqual((self.store.root/'settings.json').read_bytes(),foreign)
        self.assertTrue(any(NEW['api_key'].encode() in path.read_bytes() for path in self.store.root.glob('credential-*.json')))

    def test_retained_snapshot_drops_removed_managed_model_without_losing_future_fields(self):
        self.store.save(OLD);revision=self.store.revision()
        metadata=self.store._read('settings.json');metadata.pop('model')
        self.store._atomic('settings.json',metadata)
        record=self.store._read('credential-'+revision+'.json');record['future']={'v':2**110}
        self.store._atomic('credential-'+revision+'.json',record)
        self.native({'op':'retain'})
        retained=self.store._read('credential-'+revision+'.json')
        self.assertNotIn('model',retained);self.assertNotIn('legacy_model',retained)
        self.assertEqual(retained['future'],{'v':2**110})
        self.save(NEW)
        old=self.store.selection(revision=revision,include_key=True)
        self.assertNotIn('model',old);self.assertEqual(old['api_key'],OLD['api_key'])

    def test_lost_execution_fence_stops_before_staging_and_leaves_recovery_to_new_owner(self):
        self.seed();before=self.snapshot()
        process=self.checkpoint('Prepared',{'op':'save','selection':NEW})
        lock=self.root/'admin/state-owner.lock';lock.rename(lock.with_name('retired-owner.lock'))
        lock.write_bytes(b'');lock.chmod(0o600)
        stdout,_=self.finish(process)
        self.assertEqual(json.loads(stdout)[0]['status'],503)
        self.assertEqual(self.snapshot(),before)
        self.assertTrue((self.root/'admin'/MARKER).exists())
        self.native({'op':'selection'})
        self.assertEqual(self.snapshot(),before)
        self.assertFalse((self.root/'admin'/MARKER).exists())

    def test_recovery_rejects_a_forged_thread_rebinding_even_with_matching_file_bytes(self):
        self.seed()
        process=self.checkpoint('Prepared',{'op':'save','selection':NEW})
        self.finish(process,kill=True)
        marker=self.root/'admin'/MARKER
        intent=json.loads(marker.read_text())
        thread=next(change for change in intent['changes'] if change['name'].startswith('thread-'))
        value=json.loads(thread['after']);value['credential_id']='b'*32;thread['after']=json.dumps(value)
        marker.write_text(json.dumps(intent));marker.chmod(0o600)
        before=self.snapshot();corrupt=marker.read_bytes()
        failed=subprocess.run([DRIVER],input=json.dumps({'state':str(self.root),'operations':[]})+'\n',capture_output=True,text=True,timeout=10)
        self.assertNotEqual(failed.returncode,0);self.assertEqual(self.snapshot(),before);self.assertEqual(marker.read_bytes(),corrupt)

    @unittest.skipUnless(os.environ.get('AGENTSDOCK_NATIVE_SERVER_BIN'),'native daemon not built')
    def test_independent_daemon_recovers_settings_before_real_authenticated_listener(self):
        import http.client
        for stage,expected in [('Prepared',OLD),('Committed',NEW)]:
            with self.subTest(stage=stage):
                self.seed()
                process=self.checkpoint(stage,{'op':'save','selection':NEW})
                self.finish(process,kill=True)
                daemon=subprocess.Popen([os.environ['AGENTSDOCK_NATIVE_SERVER_BIN'],'serve','--state-dir',str(self.root),'--port','0'],
                                        env={'PATH':'/nonexistent','AGENTSDOCK_AGENT_TOKEN':'synthetic-settings-recovery-token'},
                                        stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
                try:
                    self.assertTrue(select.select([daemon.stdout],[],[],10)[0])
                    event=json.loads(daemon.stdout.readline());self.assertFalse(event['client_api_ready'])
                    self.assertFalse((self.root/'admin'/MARKER).exists())
                    self.assertEqual(self.store.selection(include_key=True),expected)
                    connection=http.client.HTTPConnection(event['address'],timeout=5)
                    try:
                        connection.request('GET','/internal/native/v1/status',headers={'X-AgentsDock-Token':'synthetic-settings-recovery-token'})
                        response=connection.getresponse();self.assertEqual(response.status,200);self.assertFalse(json.loads(response.read())['client_api_ready'])
                    finally:connection.close()
                finally:
                    if daemon.poll() is None:daemon.terminate()
                    daemon.communicate(timeout=15)
                self.assertEqual(daemon.returncode,0)

    def test_prepared_marker_can_never_rollback_a_pointer_already_selecting_the_new_key(self):
        self.seed()
        process=self.checkpoint('Pointer',{'op':'save','selection':NEW})
        self.finish(process,kill=True)
        marker=self.root/'admin'/MARKER
        intent=json.loads(marker.read_text());intent['phase']='prepared'
        marker.write_text(json.dumps(intent));marker.chmod(0o600)
        before=self.snapshot();corrupt=marker.read_bytes()
        selected=self.store.revision();key=self.store.root/('credential-'+selected+'.json')
        failed=subprocess.run([DRIVER],input=json.dumps({'state':str(self.root),'operations':[]})+'\n',capture_output=True,text=True,timeout=10)
        self.assertNotEqual(failed.returncode,0)
        self.assertEqual(self.snapshot(),before);self.assertEqual(marker.read_bytes(),corrupt)
        self.assertEqual(json.loads(key.read_text())['api_key'],NEW['api_key'])

    def test_readonly_provider_directory_returns_recoverable_error_and_keeps_old_key(self):
        if os.geteuid()==0:self.skipTest('permission fixture needs an unprivileged uid')
        self.seed();before=self.snapshot();self.store.root.chmod(0o500)
        try:
            result=self.native({'op':'save','selection':NEW})[0]
            self.assertEqual(result['status'],503)
            self.assertEqual(self.snapshot(),before)
            with self.assertRaisesRegex(RuntimeError,'provider settings transaction'):require_recovered_sessions(self.root/'sessions.json')
            self.assertEqual(self.native({'op':'selection'})[0]['result']['base_url'],OLD['base_url'])
            self.assertEqual(self.snapshot(),before)
            self.assertFalse((self.root/'admin'/MARKER).exists())
        finally:self.store.root.chmod(0o700)

    def test_forget_at_last_valid_epoch_keeps_legacy_counter_boundary_behavior(self):
        self.store.save(OLD);revision=self.store.revision()
        meta=self.store._read('settings.json');meta['connection_epoch']=2**53-2;self.store._atomic('settings.json',meta)
        record=self.store._read('credential-'+revision+'.json');record['connection_epoch']=2**53-2;self.store._atomic('credential-'+revision+'.json',record)
        self.assertTrue(self.native({'op':'reset'})[0]['result'])
        self.assertEqual(self.store._read('settings.json'),{'connection_epoch':2**53-1})
        self.assertIsNone(self.store.selection())
        before=self.snapshot()
        self.assertEqual(self.native({'op':'save','selection':NEW})[0]['status'],503)
        self.assertEqual(self.snapshot(),before)
