"""Native private-store differential tests using synthetic credentials only."""
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest
from fastapi import HTTPException
import codex_provider as provider

DRIVER=os.environ.get('AGENTSDOCK_NATIVE_CREDENTIAL_DRIVER')
OLD={'base_url':'https://original.example.invalid/v1','model':'test/model','api_key':'original-synthetic-secret-never-valid'}
NEW={'base_url':'https://replacement.example.invalid/v1','model':'different/model','api_key':'replacement-synthetic-secret-never-valid'}


@unittest.skipUnless(DRIVER,'native credential reader not built')
class NativeCodexCredentialTests(unittest.TestCase):
    def test_public_status_catalog_control_and_chat_resolution_match_host(self):
        def compare(row):
            operations=[{'op':'status'}, {'op':'for_session','session':row}]
            for summary in (False,True):
                operations.extend([{'op':'catalog','session':row,'summary':summary},
                                   {'op':'control','session':row,'summary':summary}])
            native=self.native(*operations)
            expected=[self.store.status(), self.store.for_session(row)]
            for summary in (False,True):
                expected.extend([self.store.catalog(available=True,session=row,summary=summary),
                                 self.store.control(row,summary=summary)])
            for actual,expected in zip(native,expected):
                self.assertEqual(actual,{'result':expected},
                    {key:(actual.get('result',{}).get(key),expected.get(key)) for key in actual.get('result',{}).keys()|expected.keys()
                     if actual.get('result',{}).get(key)!=expected.get(key)} if isinstance(expected,dict) else None)
        compare({'backend':'codex','codex_provider':'default'})
        self.store.save({**OLD,'connection_verified':True})
        row={'backend':'codex','codex_provider':'custom','codex_provider_revision':self.store.revision(),
             'codex_provider_binding':provider.binding(OLD),'model':'override/model','effort':'high'}
        compare(row)
        self.store.save(NEW)
        compare(row)
        pending={**row,'_codex_provider_pending':{'codex_provider':'custom',
            'codex_provider_revision':self.store.revision(),'codex_provider_binding':provider.binding(NEW),
            'model':'different/model','effort':None},'_codex_provider_pending_reason':'native-idle'}
        compare(pending)
        invalid={**row,'codex_provider_binding':provider.binding(NEW)}
        self.assertEqual(self.native({'op':'for_session','session':invalid})[0]['status'],409)
        self.store.reset()
        self.assertEqual(self.native({'op':'for_session','session':row})[0]['status'],409)
        self.assertEqual(self.native({'op':'catalog','session':row})[0],
                         {'result':self.store.catalog(available=True,session=row)})

    def setUp(self):
        temporary=tempfile.TemporaryDirectory(prefix='native-credential-contract-')
        self.addCleanup(temporary.cleanup)
        self.root=Path(temporary.name)
        (self.root/'admin').mkdir(mode=0o700)
        self.store=provider.ProviderStore(self.root/'admin/codex-provider')

    def native(self,*operations):
        process=subprocess.run([DRIVER],input=json.dumps({'state':str(self.root),'operations':operations})+'\n',
                               capture_output=True,text=True,timeout=10,env={'PATH':'/nonexistent'})
        self.assertEqual(process.returncode,0,process.stderr)
        for key in (OLD['api_key'],NEW['api_key']):self.assertNotIn(key,process.stdout)
        return json.loads(process.stdout)

    def selection(self,revision=None):
        try:return {'result':self.store.selection(revision=revision,include_revision=True)}
        except HTTPException as error:return {'status':error.status_code}

    def assert_selection(self,revision=None):
        native=self.native({'op':'selection',**({'revision':revision} if revision is not None else {})})[0]
        expected=self.selection(revision)
        if 'status' in expected:self.assertEqual(native['status'],expected['status'])
        else:self.assertEqual(native,expected)

    def test_archived_credentials_and_native_config_are_pinned_and_secret_isolated(self):
        self.store.save(OLD);old=self.store.revision()
        self.store.record_thread('old-thread',{**OLD,'credential_id':old})
        self.store.save(NEW)
        self.assert_selection();self.assert_selection(old);self.assert_selection('')
        result=self.native({'thread':'old-thread','explicit':True,'expected_key':OLD['api_key'],
                            'environment':{'HOME':'/synthetic-home','PATH':'/nonexistent','openai_api_key':'normal-synthetic-key','HTTPſ_PROXY':'http://synthetic.invalid','https_proxy':'http://synthetic.invalid','AGENTSDOCK_CODEX_PROVIDER_API_KEY':'stale-synthetic-key','KEEP':'yes'}})[0]['result']
        self.assertEqual(result['selection'],self.store.for_thread('old-thread'))
        self.assertEqual(result['authority'],{'binding':provider.binding(OLD),'credential_id':old})
        self.assertTrue(result['secret_matches']);self.assertTrue(result['redaction_registered'])
        self.assertEqual(result['environment_keys'],['AGENTSDOCK_CODEX_PROVIDER_API_KEY','HOME','KEEP','PATH','RUST_LOG'])
        self.assertEqual(result['native_config'],provider.native_config(self.store.for_thread('old-thread')))
        self.assertIn('cli_auth_credentials_store="ephemeral"',result['arguments'])
        self.assertNotIn(OLD['api_key'],result['debug'])

    def test_forget_and_legacy_empty_settings_never_resurrect_old_key(self):
        self.store.save(OLD);old=self.store.revision()
        self.store.record_thread('old-thread',{**OLD,'credential_id':old})
        self.store.reset();self.assert_selection(old)
        self.store.save(OLD);self.assert_selection(old)
        self.assertEqual(self.native({'thread':'old-thread','explicit':True})[0]['status'],409)
        self.store._atomic('settings.json',{})
        self.store._atomic('credential-'+old+'.json',{**OLD,'binding':provider.binding(OLD)})
        self.assert_selection(old)

    def test_verified_reconnection_only_restores_exact_original_endpoint_and_key(self):
        self.store.save(OLD);old=self.store.revision();self.store.reset()
        for selected in ({**NEW,'connection_verified':True},{**OLD,'api_key':'wrong-synthetic-key','connection_verified':True},OLD,{**OLD,'connection_verified':True}):
            self.store.save(selected);self.assert_selection(old)
        self.assertIsNotNone(self.native({'op':'selection','revision':old})[0]['result'])
        self.store.reset();self.assert_selection(old)

    def test_legacy_model_hash_and_retained_revision_follow_python_store(self):
        self.store.save(OLD);old=self.store.revision()
        metadata=self.store._read('settings.json');metadata.pop('connection_epoch')
        self.store._atomic('settings.json',metadata)
        self.store._atomic('credential-'+old+'.json',{'api_key':OLD['api_key'],'binding':provider.legacy_binding(OLD)})
        self.store._atomic(self.store._binding_name('legacy'),{'binding':provider.legacy_binding(OLD)})
        legacy=self.native({'thread':'legacy','explicit':True})[0]['result']
        self.assertEqual(legacy['selection'],self.store.for_thread('legacy'))
        self.store.save(NEW)
        retained=self.native({'thread':'legacy','explicit':True,'expected_key':OLD['api_key']})[0]['result']
        self.assertEqual(retained['selection'],self.store.for_thread('legacy'))
        self.assertTrue(retained['secret_matches'])
        self.assertEqual(retained['authority']['credential_id'],old)
        self.store.reset()
        self.assertEqual(self.native({'thread':'legacy','explicit':True})[0]['status'],409)

    def test_normal_scope_ignores_damaged_optional_settings_but_missing_explicit_binding_is_rejected(self):
        self.store._atomic('settings.json',{'credential_id':'invalid'})
        self.store.record_thread('normal',None)
        results=self.native({'thread':'normal','explicit':True},{'thread':'missing'},{'thread':'missing','explicit':True})
        self.assertIsNone(results[0]['result']['selection']);self.assertIsNone(results[1]['result']['selection'])
        self.assertEqual(results[2]['status'],409)

    def test_invalid_epoch_and_secret_metadata_match_fail_closed_status_without_writes(self):
        self.store.save(OLD);old=self.store.revision()
        settings=self.store._read('settings.json');record=self.store._read('credential-'+old+'.json')
        before=(self.store.root/('credential-'+old+'.json')).read_bytes()
        for value in (None,True,-1,1.0,'0',2**53-1,2**80):
            self.store._atomic('settings.json',{**settings,'connection_epoch':value})
            self.assert_selection(old)
        self.store._atomic('settings.json',settings)
        for key in ('','contains whitespace','bad\nkey','x'*4097,None,42):
            self.store._atomic('credential-'+old+'.json',{**record,'api_key':key})
            self.assert_selection(old)
        self.store._atomic('credential-'+old+'.json',record)
        self.assert_selection(old)
        self.assertEqual((self.store.root/('credential-'+old+'.json')).read_bytes(),before)

    def test_unsafe_files_and_conflicting_binding_cannot_select_a_runtime(self):
        self.store.save(OLD);old=self.store.revision()
        self.store.record_thread('thread',{**OLD,'credential_id':old})
        self.store._atomic(self.store._binding_name('thread'),{'binding':provider.binding(NEW),'credential_id':old})
        self.assertEqual(self.native({'thread':'thread','explicit':True})[0]['status'],409)
        file=self.store.root/('credential-'+old+'.json');before=file.read_bytes();file.chmod(0o644)
        self.assertEqual(self.native({'op':'selection','revision':old})[0]['status'],503)
        file.chmod(0o600);self.assertEqual(file.read_bytes(),before)
        file.unlink();file.symlink_to(self.root/'missing')
        self.assertEqual(self.native({'op':'selection','revision':old})[0]['status'],503)
        self.assertTrue(file.is_symlink())

    def test_exact_epoch_integer_boundary_and_negative_zero_match_python(self):
        self.store.save(OLD);revision=self.store.revision()
        metadata=self.store._read('settings.json');record=self.store._read('credential-'+revision+'.json')
        for epoch in (0,1,2**53-2):
            self.store._atomic('settings.json',{**metadata,'connection_epoch':epoch})
            self.store._atomic('credential-'+revision+'.json',{**record,'connection_epoch':epoch})
            self.assert_selection(revision)
        self.store._atomic('settings.json',{**metadata,'connection_epoch':0})
        path=self.store.root/('credential-'+revision+'.json')
        path.write_text(json.dumps({**record,'connection_epoch':0}).replace('"connection_epoch": 0','"connection_epoch": -0'))
        path.chmod(0o600)
        self.assert_selection(revision)

    def test_newer_ipvfuture_record_form_keeps_the_same_endpoint_binding_without_rewrite(self):
        revision='a'*32
        canonical=provider.validate_selection({'base_url':'https://[v1.test]/v1'},require_key=False)
        self.store._atomic('settings.json',{'base_url':'https://[V1.test]/v1','credential_id':revision,'connection_epoch':0})
        self.store._atomic('credential-'+revision+'.json',{'api_key':OLD['api_key'],'binding':provider.binding(canonical),'connection_epoch':0})
        before=(self.store.root/'settings.json').read_bytes()
        result=self.native({'op':'selection','revision':revision})[0]['result']
        self.assertEqual(result['base_url'],canonical['base_url'])
        self.assertEqual((self.store.root/'settings.json').read_bytes(),before)

    def test_url_normalization_and_identity_hash_match_maintained_policy(self):
        revision='a'*32
        cases=[' HTTPS://EXAMPLE.invalid:000443/V1/// ','http://LOCALHOST:8080/v1','http://[::1]:80/v1',
               'https://[::1%eth0]/v1','https://[::1%]/v1','https://[::1%a%b]/v1','https://[v1.test]/v1','https://[V1.test]/v1','https://[v1.foo%a%b]/v1',
               'https://[::1]x/v1','https://[::1]:/v1','https://[127.0.0.1]/v1','https://user:pass@host/v1',
               'https://host/v1?x=1','https://host/v1#x','http://external.invalid/v1','https://host:65536/v1',
               'https://host:0/v1','https://host:/v1','https://host:00080/v1','https://host?/','https://host?','https://host#',
               'https://host/#','https://host/v1/responses///','https://host/v1/chat/completions','https://host\\other/v1',
               'https://é.invalid/v1','https://host/%2Fv1','https://host/a/../b','\x1chttps://host/v1\x1f']
        rng=random.Random(793)
        for _ in range(100):
            scheme=rng.choice(['https','HTTP','ftp']);host=rng.choice(['LOCALHOST','host.invalid','127.0.0.1','[::1]','[::1%zone]'])
            cases.append(f'{scheme}://{host}{rng.choice(["",":",":1",":00080",":65535",":65536"])}{rng.choice(["","/v1/","/responses","/v1?","/v1?x=y"])}')
        for url in cases:
            with self.subTest(url=url):
                try:canonical=provider.validate_selection({'base_url':url,'model':'model'},require_key=False)
                except HTTPException:canonical={'base_url':'https://invalid-placeholder.invalid','model':'model'}
                self.store._atomic('settings.json',{'base_url':url,'model':'model','credential_id':revision,'connection_epoch':0})
                self.store._atomic('credential-'+revision+'.json',{'api_key':OLD['api_key'],'binding':provider.binding(canonical),'connection_epoch':0})
                self.assert_selection(revision)
