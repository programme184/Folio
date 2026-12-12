"""Key-free native catalog/protocol policy against maintained Python helpers."""
import copy
import json
import os
from pathlib import Path
import subprocess
import unittest

import codex_provider as provider
import codex_side_question as side

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_CATALOG_DRIVER')


@unittest.skipUnless(DRIVER and Path(DRIVER).is_file(), 'native catalog driver not built')
class NativeCodexCatalogTests(unittest.TestCase):
    def native(self, **request):
        result = subprocess.run([DRIVER], input=json.dumps(request) + '\n', text=True,
                                capture_output=True, timeout=10, env={'PATH': '/nonexistent'})
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def test_models_preserve_unknown_tools_instructions_and_clear_only_reasoning_defaults(self):
        row = {'slug': 'model-x', 'instructions': 'synthetic native instructions',
               'unknown_future': {'large': 2 ** 110 + 1, 'retain': [True, None],
                                  'opaque': {'$serde_json::private::Number': '123'}},
               'default_reasoning_level': 'high', 'default_reasoning_summary': 'auto',
               'use_responses_lite': True, 'supports_reasoning_summary_parameter': False,
               'supports_experimental_context': True, 'multi_agent_reasoning_effort': 'high'}
        for slug in ('model-x', ' model-x ', '\x1cmodel-x\x1f', 'x' * 256):
            payload = {'models': [{**row, 'slug': slug}], 'unknown_top': 'discard'}
            before = copy.deepcopy(payload)
            self.assertEqual(self.native(op='models', payload=payload),
                             {'result': provider.native_catalog_without_reasoning_defaults(payload)})
            self.assertEqual(payload, before)

    def test_invalid_catalogs_and_duplicate_normalized_identities_reject(self):
        cases = [None, [], {}, {'models': None}, {'models': []}, {'models': [None]}, {'models': [{}]},
                 {'models': [{'slug': 'x'}] * 2}, {'models': [{'slug': ' x'}, {'slug': 'x '}]},
                 {'models': [{'slug': f'model-{index}'} for index in range(513)]}]
        for value in (None, True, 19, '', 'x' * 257, 'white space', 'unicode-é', 'control\x7f'):
            cases.append({'models': [{'slug': value}]})
        for payload in cases:
            with self.subTest(payload_type=type(payload).__name__):
                with self.assertRaises(Exception):
                    provider.native_catalog_without_reasoning_defaults(payload)
                self.assertEqual(self.native(op='models', payload=payload), {'error': 'Protocol'})

    def test_isolation_overrides_and_flattened_toml_values_match(self):
        expected = side.isolated_config()
        self.assertEqual(self.native(op='isolation'), {'result': expected})
        for config in (expected, {'provider': {'safe-key': {'enabled': False}}, 'a': [], 'b': 'quoted " value'},
                       {'text': 'unicode-é\nline', 'array': [1, False, 'x'], 'integer': 2 ** 110}):
            native = self.native(op='arguments', config=config)['result']
            legacy = provider.config_args(config)

            def values(arguments):
                self.assertTrue(all(value == '-c' for value in arguments[::2]))
                return {key: json.loads(raw) for key, raw in (value.split('=', 1) for value in arguments[1::2])}

            self.assertEqual(values(native), values(legacy))
        for name in ('bad.key', ' space', '1numeric', 'unicode-é', ''):
            self.assertIn('error', self.native(op='arguments', config={'parent': {name: True}}))

    def test_protocol_field_removal_and_empty_environment_description_match(self):
        fork = {key: {} for key in ('excludeTurns', 'runtimeWorkspaceRoots', 'cwd', 'developerInstructions',
                                    'config', 'sandbox', 'approvalPolicy', 'permissions', 'approvalsReviewer')}
        fork['ephemeral'] = {'type': ['null', 'boolean']}
        schema = {'definitions': {'ThreadForkParams': {'properties': fork}, 'TurnStartParams': {'properties': {
            'environments': {'type': ['null', 'array'], 'description': 'An empty list disables environment access.'}}}}}
        cases = [schema, None, {}, {'definitions': []}]
        for key in fork:
            value = copy.deepcopy(schema)
            del value['definitions']['ThreadForkParams']['properties'][key]
            cases.append(value)
        for kind in (None, 3, [], {}, 'array', ['array'], ['string']):
            value = copy.deepcopy(schema)
            value['definitions']['TurnStartParams']['properties']['environments']['type'] = kind
            cases.append(value)
        for value in cases:
            expected = {'fork': side.supports_native_side_chat(value),
                        'empty_environments': side._supports_empty_turn_environments(value)}
            self.assertEqual(self.native(op='protocol', schema=value), {'result': expected})
