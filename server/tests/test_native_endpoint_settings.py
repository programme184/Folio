"""Actual HTTP key proof to owned native settings commit; no UI acceptance."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import codex_provider as provider
from server.tests.test_native_endpoint import peer, KEY

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_SETTINGS_DRIVER')


@unittest.skipUnless(DRIVER and Path(DRIVER).is_file(), 'native settings driver not built')
class NativeEndpointSettingsTests(unittest.TestCase):
    def call(self, root, selected, **extra):
        result = subprocess.run([DRIVER], input=json.dumps({'op': 'credential_change', 'state': str(root),
                                'selection': selected, **extra}) + '\n', text=True, capture_output=True,
                                env={'PATH': '/nonexistent'}, timeout=25)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn(KEY, result.stdout + result.stderr)
        return json.loads(result.stdout)

    def test_actual_key_evidence_commits_legacy_readable_settings(self):
        with tempfile.TemporaryDirectory(prefix='native-credential-commit-') as directory, peer(
                lambda _p, h, _n: (200, {'data': []}, {}) if h.get('Authorization') else (401, {}, {})) as (base, requests):
            root = Path(directory)
            (root / '.native-settings-fixture').touch(mode=0o600)
            selected = {'base_url': base, 'api_key': KEY}
            result = self.call(root, selected)
            self.assertNotIn('error', result)
            self.assertEqual(len(requests), 2)
            store = provider.ProviderStore(root / 'admin/codex-provider')
            current = store.selection(include_key=True)
            self.assertEqual(current['base_url'], base)
            self.assertEqual(current['api_key'], KEY)
            self.assertTrue(json.loads((store.root / 'settings.json').read_text())['connection_verified'])
            self.assertFalse(result['pending'])

    def test_public_catalog_or_changed_claim_cannot_mutate_settings(self):
        for public, changed in ((True, False), (False, True)):
            with self.subTest(public=public, changed=changed), tempfile.TemporaryDirectory(prefix='native-credential-reject-') as directory, peer(
                    lambda _p, h, _n: (200, {'data': []}, {}) if public or h.get('Authorization') else (401, {}, {})) as (base, _):
                root = Path(directory)
                (root / '.native-settings-fixture').touch(mode=0o600)
                store = provider.ProviderStore(root / 'admin/codex-provider')
                store.save({'base_url': 'https://original.invalid/v1', 'api_key': 'original-synthetic-key'})
                before = {path.name: path.read_bytes() for path in store.root.iterdir() if path.is_file()}
                selected = {'base_url': base, 'api_key': KEY}
                result = self.call(root, selected, persist_selection={**selected, 'api_key': 'different-key'} if changed else selected)
                self.assertEqual(result['error']['status'], 409)
                self.assertEqual({path.name: path.read_bytes() for path in store.root.iterdir() if path.is_file()}, before)
