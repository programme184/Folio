"""Real loopback HTTP differential tests for native endpoint read operations."""
import asyncio
from contextlib import contextmanager
import gzip
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import threading
import time
import unittest

import codex_provider as provider
import provider_connections as connections

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_ENDPOINT_DRIVER')
KEY = 'synthetic-native-endpoint-key'


@contextmanager
def peer(callback):
    requests = []
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append((self.path, dict(self.headers)))
            status, payload, headers = callback(self.path, self.headers, len(requests))
            raw = payload if isinstance(payload, bytes) else json.dumps(payload).encode()
            self.send_response(status)
            for name, value in headers.items():
                self.send_header(name, value)
            self.send_header('Content-Length', str(len(raw)))
            self.end_headers()
            try:
                self.wfile.write(raw)
            except (BrokenPipeError, ConnectionResetError):
                pass
        def log_message(self, *_):
            pass
    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f'http://127.0.0.1:{server.server_port}', requests
    finally:
        server.shutdown()
        thread.join()
        server.server_close()


@unittest.skipUnless(DRIVER and Path(DRIVER).is_file(), 'native endpoint driver not built')
class NativeEndpointTests(unittest.TestCase):
    def call(self, value):
        result = subprocess.run([DRIVER], input=json.dumps(value), text=True, capture_output=True,
                                timeout=25, env={'PATH': '/nonexistent', 'HTTP_PROXY': 'http://127.0.0.1:1',
                                                 'HTTPS_PROXY': 'http://127.0.0.1:1', 'ALL_PROXY': 'http://127.0.0.1:1'})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn(KEY, result.stdout + result.stderr)
        return json.loads(result.stdout)['result']

    def compare(self, callback, *, op='discover', protocol='responses', auth='bearer', suffix='/prefix', model=None):
        with peer(callback) as (base, requests):
            selected = {'base_url': base + suffix, 'api_key': KEY, 'model': model}
            native = self.call({'op': op, 'selection': selected, 'protocol': protocol, 'auth_header': auth})
            native_requests = requests[:]
            requests.clear()
            if op == 'credentials':
                python = asyncio.run(connections.probe_credentials({**selected, 'protocol': protocol, 'auth_header': auth}))
            else:
                python = provider.endpoint_model_catalog({**selected, 'auth_header': auth}, protocol=protocol)
                native = {key: native[key] for key in python}
            self.assertEqual(native, python)
            self.assertEqual([path for path, _ in native_requests], [path for path, _ in requests])
            for _, headers in native_requests:
                lowered = {key.lower(): value for key, value in headers.items()}
                self.assertNotIn('cookie', lowered)
                self.assertNotIn('referer', lowered)
            return native, native_requests

    def test_inventory_filters_duplicates_unknowns_and_explicit_metadata(self):
        entries = [{'id': 'fixture/a', 'name': ' First ', 'reasoning_efforts': ['high', {'effort': 'low'}, 'bad', 'high'], 'supports_reasoning_summary_parameter': True},
                   {'id': 'fixture/a', 'name': 'Duplicate'}, {'id': 'fixture/unknown'},
                   {'id': 'text-embedding-3'}, {'id': 'fixture/image', 'type': 'image'},
                   {'id': 'tts-override', 'type': 'chat'}, {'id': 'no-tools', 'capabilities': {'tools': False}},
                   {'id': 'no-tools2', 'supported_parameters': ['temperature']},
                   {'id': ' bad\nmodel '}, {'id': ' fixture/trim '}, None, 1,
                   {'id': 'private-marker', '$serde_json::private::Number': '1'}]
        result, _ = self.compare(lambda *_: (200, {'data': entries}, {}), model='selected')
        self.assertEqual([row['value'] for row in result['models']], ['fixture/a', 'fixture/unknown', 'tts-override', 'fixture/trim', 'private-marker'])
        self.assertEqual(result['default_model'], 'selected')
        self.assertEqual(result['model_capabilities']['fixture/a']['compatibility'], 'unverified')

    def test_anthropic_header_prefix_pagination_and_no_arbitrary_next(self):
        def callback(path, headers, count):
            self.assertEqual(headers.get('x-api-key'), KEY)
            self.assertIsNone(headers.get('Authorization'))
            self.assertEqual(headers.get('anthropic-version'), '2023-06-01')
            return 200, {'data': [{'id': f'model{count}'}], 'has_more': count < 2,
                         'last_id': 'cursor /?&', 'next': 'http://127.0.0.1:1/steal'}, {}
        result, requests = self.compare(callback, protocol='anthropic', auth='x-api-key', suffix='')
        self.assertEqual(len(requests), 2)
        self.assertTrue(requests[0][0].startswith('/v1/models?limit=1000'))
        self.assertEqual(result['default_model'], '')

    def test_repeated_cursor_and_five_page_limits(self):
        self.compare(lambda *_: (200, {'data': [{'id': 'model'}], 'has_more': True, 'last_id': 'same'}, {}))
        result, requests = self.compare(lambda _p, _h, n: (200, {'data': [{'id': f'model{n}'}], 'has_more': True, 'last_id': str(n)}, {}))
        self.assertEqual(len(requests), 5)
        self.assertEqual(result['discovery_status'], 'partial')

    def test_auth_failure_clears_inventory_other_failures_retain_partial(self):
        for status in (401, 403, 302, 429, 500):
            with self.subTest(status=status):
                self.compare(lambda _p, _h, n: (200, {'data': [{'id': 'first'}], 'has_more': True}, {}) if n == 1 else (status, {'error': KEY}, {'Location': 'http://127.0.0.1:1/steal'}))

    def test_empty_malformed_gzip_and_byte_limit(self):
        for raw in (b'null', b'{', b'{"data":{}}', b'{"data":[]}',
                    b'{"data":[{"id":"first"}],"data":[{"id":"last"}]}',
                    b'{"data":[{"id":"model"}],"padding":"' + b'x' * (8*1024*1024) + b'"}'):
            with self.subTest(length=len(raw)):
                self.compare(lambda *_: (200, raw, {}))
        self.compare(lambda *_: (200, gzip.compress(b'{"data":[{"id":"model"}]}'), {'Content-Encoding': 'gzip'}))

    def test_single_attempt_read_timeout_does_not_retry(self):
        def callback(*_):
            time.sleep(4)
            return 200, {'data': [{'id': 'model'}]}, {}
        result, requests = self.compare(callback)
        self.assertEqual(result['discovery_status'], 'unavailable')
        self.assertEqual(len(requests), 1)

    def test_model_bound_returns_partial_without_inference(self):
        result, _ = self.compare(lambda *_: (200, {'data': [{'id': f'model{n}'} for n in range(600)]}, {}))
        self.assertEqual(len(result['models']), 512)
        self.assertEqual(result['discovery_status'], 'partial')

    def test_byte_encodings_bom_duplicate_tokens_and_nonfinite_metadata(self):
        text = '{"data":[{"id":"model","reasoning_supported":NaN,"reasoning_summary_supported":Infinity}],"other":-Infinity}'
        for encoding in ('utf-8-sig', 'utf-16', 'utf-16-le', 'utf-16-be', 'utf-32', 'utf-32-le', 'utf-32-be'):
            with self.subTest(encoding=encoding):
                self.compare(lambda *_: (200, text.encode(encoding), {}))

    def test_credentials_must_distinguish_authenticated_request(self):
        for public_status, expected in ((401, 'verified'), (403, 'verified'), (200, 'model_required'), (302, 'model_required'), (500, 'model_required')):
            with self.subTest(public=public_status):
                result, requests = self.compare(lambda _p, h, _n: (200, {'data': [{'id': 'model'}]}, {}) if h.get('Authorization') else (public_status, {}, {}), op='credentials')
                self.assertEqual(result, expected)
                self.assertEqual(len(requests), 2)
                self.assertIn('authorization', {key.lower(): value for key, value in requests[0][1].items()})
                self.assertNotIn('authorization', {key.lower(): value for key, value in requests[1][1].items()})

    def test_credentials_status_malformed_and_oversized_response(self):
        for status in (401, 403, 429, 404, 405, 302, 500):
            with self.subTest(status=status):
                self.compare(lambda *_: (status, {'error': KEY}, {'Location': 'http://127.0.0.1:1/steal'}), op='credentials')
        for payload in ({'data': [{'id': 1}]}, {'data': {}}, b'{', {'data': [], 'padding': 'x' * (2*1024*1024)}):
            self.compare(lambda *_: (200, payload, {}), op='credentials')

    def test_capability_metadata_precedence_native_fallback_and_labels(self):
        native = {'models': [{'slug': 'model', 'supported_reasoning_levels': [{'effort': 'high'}]}]}
        for entry in ({}, {'owned_by': 'openai', 'mode': 'responses'},
                      {'owned_by': 'openai', 'mode': 'responses', 'reasoning_supported': None},
                      {'capabilities': {'reasoning_efforts': ['high']}, 'reasoning': {'efforts': ['low']}},
                      {'reasoning_supported': False, 'reasoning_efforts': ['high']},
                      {'type': 'image', 'kind': 'chat'}, {'output_modalities': ['audio']},
                      {'supported_reasoning_efforts': None, 'reasoning_efforts': ['low']}):
            for model in ('vendor/model', 'tts-native'):
                self.assertEqual(self.call({'op': 'capability', 'entry': entry, 'model': model, 'native_models': native}),
                                 provider.discovered_model_capability(entry, model, native))

    def test_opaque_key_proof_is_scoped_and_does_not_claim_model_verification(self):
        with peer(lambda _p, h, _n: (200, {'data': []}, {}) if h.get('Authorization') else (401, {}, {})) as (base, _):
            selected = {'base_url': base, 'api_key': KEY}
            for claim, protocol, verifies in (({**selected, 'model': 'arbitrary-model'}, 'responses', True),
                                               ({**selected, 'api_key': 'different-key'}, 'responses', False),
                                               ({**selected, 'base_url': base + '/other'}, 'responses', False),
                                               (selected, 'anthropic', False)):
                result = self.call({'op': 'credentials_proof', 'selection': selected, 'claim': claim, 'protocol': protocol})
                self.assertEqual(result, {'status': 'verified', 'verifies': verifies})


if __name__ == '__main__':
    unittest.main()
