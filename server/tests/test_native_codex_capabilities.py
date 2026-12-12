"""Legacy-compatible private cache data, scopes and distinct evidence lifetimes."""
import copy
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from fastapi import HTTPException
import codex_provider as provider

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_CAPABILITIES_DRIVER')
OLD = {'base_url': 'https://old.example.invalid/v1', 'api_key': 'synthetic-capability-key', 'model': 'model'}


@unittest.skipUnless(DRIVER and Path(DRIVER).is_file(), 'native capability driver not built')
class NativeCapabilityTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix='native-capability-contract-')
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.python = self.root / 'python'
        self.native = self.root / 'native'
        self.store = provider.ProviderStore(self.python / 'admin/codex-provider')
        self.store.save(OLD)
        self.revision = self.store.revision()
        shutil.copytree(self.python, self.native)
        self.mark()

    def mark(self):
        (self.native / '.native-capabilities-fixture').touch(mode=0o600)

    def call(self, *operations):
        result = subprocess.run([DRIVER], input=json.dumps({'state': str(self.native), 'operations': operations}) + '\n',
                                text=True, capture_output=True, timeout=15, env={'PATH': '/nonexistent'})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn(OLD['api_key'], result.stdout + result.stderr)
        return json.loads(result.stdout)

    def reference(self, operations):
        store = provider.ProviderStore(self.store.root)
        results = []
        for operation in operations:
            try:
                name = operation['op']
                if name == 'restart':
                    store = provider.ProviderStore(self.store.root)
                    results.append({'result': None})
                    continue
                if name == 'save':
                    selected = copy.deepcopy(operation['selection'])
                    if operation.get('verified'):
                        selected['connection_verified'] = True
                    store.save(selected)
                    results.append({'result': None})
                    continue
                if name == 'reset':
                    store.reset()
                    results.append({'result': None})
                    continue
                selected = (copy.deepcopy(operation['unsaved']) if 'unsaved' in operation
                            else store.selection(include_key=True, revision=operation.get('revision'), include_revision=True))
                if selected and 'model' in operation:
                    selected['model'] = operation['model']
                with patch.object(provider.time, 'time', return_value=operation.get('now', 1000.0)):
                    if name == 'catalog':
                        store.cache_catalog(selected, copy.deepcopy(operation['catalog']))
                        value = None
                    elif name == 'observe':
                        store.cache_model_capability(selected, operation['capability'])
                        value = None
                    elif name == 'cached':
                        value = store.cached_catalog(selected)
                    elif name == 'options':
                        catalog = store.cached_catalog(selected)
                        requested = {'model': operation.get('requested_model')}
                        value = {'effort': provider.runtime_effort(requested, catalog, operation.get('effort')),
                                 'summary': provider.runtime_summary(requested, catalog)}
                    else:
                        self.fail(name)
                results.append({'result': value})
            except HTTPException as error:
                results.append({'status': error.status_code})
        return results

    def compare(self, *operations):
        native = self.call(*operations)
        expected = self.reference(operations)
        for index, (actual, reference) in enumerate(zip(native, expected, strict=True)):
            with self.subTest(operation=index, name=operations[index]['op']):
                if 'status' in reference:
                    self.assertEqual(actual['status'], reference['status'])
                elif operations[index]['op'] == 'save':
                    self.assertRegex(actual['result'], r'^[0-9a-f]{32}$')
                else:
                    self.assertEqual(actual, reference)
        return native

    def mirror(self, name, value):
        self.store._atomic(name, value)
        target = self.native / 'admin/codex-provider' / name
        shutil.copyfile(self.store.root / name, target)
        target.chmod(0o600)

    def record(self, *, summary=False):
        selected = self.store.selection(include_key=True, include_revision=True)
        return {'version': 1, 'credential_id': self.revision, 'binding': provider.binding(selected),
                'catalog_key': provider.catalog_key(selected), 'models' if summary else 'catalog': {}}

    def test_public_capability_policy_filters_types_and_preserves_effort_order(self):
        cases = [None, {}, {'kind': 'chat', 'compatibility': 'verified'},
                 {'reasoning_efforts': ['high', 'low', 'high', {'effort': 'max'}, 'invented', False]},
                 {'reasoning_efforts': ['high'], 'reasoning_supported': False},
                 {'reasoning_supported': True, 'reasoning_summary_supported': True},
                 {'reasoning_summary_supported': 1, 'compatibility': 'invalid', 'kind': 'tool'}]
        for value in cases:
            result = subprocess.run([DRIVER], input=json.dumps({'op': 'policy', 'value': value}) + '\n',
                                    capture_output=True, text=True, env={'PATH': '/nonexistent'}, timeout=5)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(result.stdout), provider.model_capability(value))

    def test_inventory_refresh_probe_overlay_restart_and_ttl_match(self):
        listed = {'models': [{'value': 'model', 'label': ' Label '}, {'value': 'other', 'label': 'Other'}],
                  'model_capabilities': {'model': {'kind': 'chat', 'reasoning_efforts': ['high', 'low']}}}
        deny = copy.deepcopy(listed)
        deny['model_capabilities']['model']['reasoning_supported'] = False
        summary_deny = copy.deepcopy(deny)
        summary_deny['model_capabilities']['model']['reasoning_summary_supported'] = False
        self.compare({'op': 'catalog', 'catalog': listed}, {'op': 'cached'},
                     {'op': 'observe', 'capability': {'compatibility': 'verified', 'reasoning_summary_supported': True}},
                     {'op': 'catalog', 'catalog': deny}, {'op': 'cached'},
                     {'op': 'observe', 'capability': {'compatibility': 'unverified'}}, {'op': 'cached'},
                     {'op': 'catalog', 'catalog': summary_deny}, {'op': 'cached'},
                     {'op': 'restart'}, {'op': 'cached'}, {'op': 'cached', 'now': 1300.0},
                     {'op': 'cached', 'now': 999.0}, {'op': 'options', 'requested_model': 'model', 'effort': 'high'})
        for prefix in ('model-catalog-', 'summary-capabilities-'):
            name = prefix + self.revision + '.json'
            self.assertEqual(json.loads((self.store.root / name).read_text()),
                             json.loads((self.native / 'admin/codex-provider' / name).read_text()))

    def test_unsaved_checks_never_persist_summary_and_cannot_cross_endpoint_key_or_model(self):
        unsaved = {**OLD, 'api_key': 'different-unsaved-key'}
        operations = [{'op': 'catalog', 'unsaved': unsaved, 'catalog': {'models': [{'value': 'model'}]}},
                      {'op': 'observe', 'unsaved': unsaved, 'capability': {'compatibility': 'verified', 'reasoning_summary_supported': True}},
                      {'op': 'cached', 'unsaved': unsaved}, {'op': 'cached', 'unsaved': unsaved, 'model': 'other'},
                      {'op': 'cached'}, {'op': 'cached', 'unsaved': {**unsaved, 'base_url': 'https://other.example.invalid/v1'}},
                      {'op': 'restart'}, {'op': 'cached', 'unsaved': unsaved}]
        self.compare(*operations)
        for root in (self.store.root, self.native / 'admin/codex-provider'):
            self.assertFalse(list(root.glob('summary-capabilities-*.json')))
            self.assertFalse(list(root.glob('model-catalog-*.json')))

    def test_saved_summary_lru_retains_raw_insertion_order_across_processes(self):
        name = 'summary-capabilities-' + self.revision + '.json'
        record = self.record(summary=True)
        record['models'] = {f'z-{index:04}': bool(index % 2) for index in reversed(range(512))}
        self.mirror(name, record)
        self.compare({'op': 'observe', 'model': 'added-a', 'capability': {'reasoning_summary_supported': True}},
                     {'op': 'observe', 'model': 'z-0009', 'capability': {'reasoning_summary_supported': False}},
                     {'op': 'observe', 'model': 'added-b', 'capability': {'reasoning_summary_supported': True}},
                     {'op': 'restart'}, {'op': 'cached'})
        python = json.loads((self.store.root / name).read_text())['models']
        native = json.loads((self.native / 'admin/codex-provider' / name).read_text())['models']
        self.assertEqual(list(native.items()), list(python.items()))
        self.assertNotIn('z-0511', native)
        self.assertEqual(list(native)[-2:], ['z-0009', 'added-b'])

    def test_invalid_optional_records_fail_soft_and_remain_unchanged(self):
        name = 'model-catalog-' + self.revision + '.json'
        good = self.record()
        good['catalog'] = {'models': [{'value': 'model', 'label': 'Model'}], 'model_capabilities': {'model': {'kind': 'chat'}}, 'fetched_at': 1000.0}
        cases = [{**good, 'binding': 'b' * 64}, {**good, 'catalog_key': 'a' * 64},
                 {**good, 'credential_id': 'f' * 32}, {**good, 'version': 2},
                 {**good, 'catalog': {**good['catalog'], 'models': [{'value': 'model'}] * 2}},
                 {**good, 'catalog': {**good['catalog'], 'model_capabilities': {'model': None}}}]
        for record in cases:
            self.mirror(name, record)
            before = (self.native / 'admin/codex-provider' / name).read_bytes()
            self.compare({'op': 'cached'})
            self.assertEqual((self.native / 'admin/codex-provider' / name).read_bytes(), before)

    def test_unicode_encoded_size_gate_and_runtime_cache_survive_optional_write_failure(self):
        rows = [{'value': f'model-{index}', 'label': 'é' * 160} for index in range(512)]
        self.compare({'op': 'catalog', 'catalog': {'models': rows}}, {'op': 'cached'},
                     {'op': 'restart'}, {'op': 'cached'})
        name = 'model-catalog-' + self.revision + '.json'
        self.assertFalse((self.native / 'admin/codex-provider' / name).exists())
        for root in (self.store.root, self.native / 'admin/codex-provider'):
            (root / name).mkdir(mode=0o700)
        self.compare({'op': 'catalog', 'catalog': {'models': [{'value': 'model'}]}}, {'op': 'cached'})
        self.assertTrue((self.native / 'admin/codex-provider' / name).is_dir())

    def test_successful_summary_observation_survives_refresh_and_reloads_without_basic_status(self):
        result = self.compare({'op': 'observe', 'capability': {'compatibility': 'verified', 'reasoning_summary_supported': True}},
                              {'op': 'catalog', 'catalog': {'models': [{'value': 'model'}]}}, {'op': 'cached'},
                              {'op': 'restart'}, {'op': 'cached'},
                              {'op': 'options', 'requested_model': 'model', 'effort': 'invented'})
        before = result[2]['result']['model_capabilities']['model']
        after = result[4]['result']['model_capabilities']['model']
        self.assertEqual(before['compatibility'], 'verified')
        self.assertEqual(after['compatibility'], 'unverified')
        self.assertIs(after['reasoning_summary_supported'], True)
        self.assertEqual(result[-1]['result'], {'effort': '', 'summary': 'auto'})

    def test_discovery_failure_retains_own_saved_inventory_and_legacy_default_is_not_selected(self):
        name = 'model-catalog-' + self.revision + '.json'
        record = self.record()
        record['catalog'] = {'models': [{'value': 'old-model'}], 'model_capabilities': {},
                             'default_model': 'legacy-default', 'fetched_at': 900.0, 'discovery_status': 'ready'}
        self.mirror(name, record)
        self.compare({'op': 'catalog', 'model': None, 'catalog': {'discovery_status': 'unavailable', 'models': [{'value': 'foreign'}]}},
                     {'op': 'cached', 'model': None}, {'op': 'restart'}, {'op': 'cached', 'model': None})
        metadata = json.loads((self.native / 'admin/codex-provider' / name).read_text())['catalog']
        self.assertEqual(metadata['legacy_default_model'], 'legacy-default')
        self.assertEqual(metadata['models'], [{'value': 'old-model', 'label': 'old-model'}])

    def test_rotation_forget_and_verified_restore_keep_original_revision_scope(self):
        self.compare({'op': 'observe', 'capability': {'compatibility': 'verified', 'reasoning_summary_supported': True}},
                     {'op': 'save', 'selection': {**OLD, 'api_key': 'replacement-synthetic-key'}},
                     {'op': 'cached'}, {'op': 'cached', 'revision': self.revision},
                     {'op': 'reset'}, {'op': 'cached', 'revision': self.revision}, {'op': 'cached'},
                     {'op': 'save', 'selection': OLD, 'verified': True},
                     {'op': 'cached', 'revision': self.revision})

    def test_unsafe_optional_summary_slot_retains_process_evidence_without_following_link(self):
        name = 'summary-capabilities-' + self.revision + '.json'
        for root in (self.store.root, self.native / 'admin/codex-provider'):
            protected = root.parent / 'protected.json'
            protected.write_text('{"do_not_replace":true}')
            protected.chmod(0o600)
            (root / name).symlink_to(protected)
        result = self.compare({'op': 'observe', 'capability': {'reasoning_summary_supported': True}}, {'op': 'cached'})
        self.assertIs(result[-1]['result']['model_capabilities']['model']['reasoning_summary_supported'], True)
        for root in (self.store.root, self.native / 'admin/codex-provider'):
            self.assertTrue((root / name).is_symlink())
            self.assertEqual((root.parent / 'protected.json').read_text(), '{"do_not_replace":true}')

    def test_summary_reader_keeps_literal_private_marker_model_names_and_last_outer_member(self):
        name = 'summary-capabilities-' + self.revision + '.json'
        record = self.record(summary=True)
        record['models'] = {'$serde_json::private::RawValue': True, '$serde_json::private::Number': False, 'model': True}
        raw = json.dumps(record).replace('"models": {', '"models": null, "models": {')
        for root in (self.store.root, self.native / 'admin/codex-provider'):
            (root / name).write_text(raw)
            (root / name).chmod(0o600)
        self.compare({'op': 'cached'}, {'op': 'observe', 'capability': {'reasoning_summary_supported': False}},
                     {'op': 'restart'}, {'op': 'cached'})
