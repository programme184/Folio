"""Differential native auth tests keep ordinary and privileged realms distinct."""
import importlib.util
import base64
import itertools
import os
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from starlette.datastructures import Headers, QueryParams

import agent_server as server


@unittest.skipUnless(importlib.util.find_spec('_agentsdock_journal_scan'), 'native extension not built')
class RustIdentityTests(unittest.TestCase):
    def test_websocket_auth_matches_canonical_desktop_offers(self):
        import _agentsdock_journal_scan as native
        if not hasattr(native, 'identity_websocket_authorized'):
            self.skipTest('new native WebSocket policy not built')
        endpoint = 'agentsdock-events-v1'
        for expected, offered_token, header_token, query_token in itertools.product(
                ('', 'secret', '中文'), ('', 'secret', 'wrong', '中文'),
                (None, 'secret'), (None, 'secret')):
            token_offer = ('agentsdock-token.' + base64.urlsafe_b64encode(
                offered_token.encode()).decode().rstrip('=')) if offered_token else ''
            protocols = [endpoint] + ([token_offer] if token_offer else [])
            headers = [(b'sec-websocket-protocol', ', '.join(protocols).encode())]
            if header_token is not None:
                headers.append((b'authorization', ('Bearer ' + header_token).encode()))
            socket = SimpleNamespace(
                headers=Headers(raw=headers),
                query_params=QueryParams({'token': query_token} if query_token else {}),
                scope={'headers': headers},
            )
            with patch.object(server, 'AGENT_TOKEN', expected):
                with patch.dict(os.environ, {'AGENTSDOCK_RUST_IDENTITY': '0'}):
                    legacy_auth = server.websocket_authorized(socket)
                    legacy_protocol = server.websocket_endpoint_subprotocol(socket, endpoint)
                with patch.dict(os.environ, {'AGENTSDOCK_RUST_IDENTITY': '1'}):
                    self.assertEqual(server.websocket_authorized(socket), legacy_auth)
                    self.assertEqual(server.websocket_endpoint_subprotocol(socket, endpoint), legacy_protocol)
                self.assertEqual(
                    native.identity_websocket_authorized(
                        expected, headers, query_token, protocols),
                    legacy_auth,
                    (expected, protocols, header_token, query_token),
                )
                self.assertEqual(
                    native.identity_websocket_endpoint_subprotocol(
                        expected, endpoint, protocols),
                    legacy_protocol,
                )

    def test_ordinary_request_auth_matches_legacy_header_and_query_realm(self):
        import _agentsdock_journal_scan as native
        if not hasattr(native, 'identity_ordinary_request_authorized'):
            self.skipTest('new native ordinary request policy not built')
        items = [
            (b'authorization', b'Bearer secret'),
            (b'Authorization', b'bearer wrong'),
            (b'x-agentsdock-token', b'secret'),
            (b'x-zenithdock-token', b'secret'),
            (b'x-agentsdock-token', b'wrong'),
            (b'cookie', b'secret'),
        ]
        for expected in ('', 'secret', 'wrong', '中文'):
            with patch.object(server, 'AGENT_TOKEN', expected), patch.dict(
                    os.environ, {'AGENTSDOCK_RUST_IDENTITY': '0'}):
                for size in range(3):
                    for headers in itertools.product(items, repeat=size):
                        # Real ASGI/Hyper HTTP stacks canonicalize wire names.
                        headers = [(name.lower(), value) for name, value in headers]
                        for query in ({}, {'token': 'secret'}, {'token': '中文'}):
                            request = SimpleNamespace(
                                headers=Headers(raw=list(headers)),
                                query_params=QueryParams(query),
                            )
                            actual = native.identity_ordinary_request_authorized(
                                expected, list(headers), query.get('token'))
                            self.assertEqual(actual, server.request_authorized(request),
                                             (expected, headers, query))

    def compare(self, function, *args):
        results=[]
        for mode in ('0','1'):
            with patch.dict(os.environ, {'AGENTSDOCK_RUST_IDENTITY': mode}):
                results.append(function(*args))
        self.assertEqual(results[0],results[1])
        return results[1]

    def test_token_matching_and_bearer_syntax(self):
        for expected,candidate in itertools.product(['','secret','中文','\ud800'],[None,'','secret','wrong','中文','\ud800',b'secret',42]):
            with patch.object(server,'AGENT_TOKEN',expected):
                self.compare(server.token_matches,candidate)
        for value in [None,'','Bearer','Bearer ','Bearer  ','Bearer secret','bearer secret','BEARER secret','Basic secret',' Bearer secret','Bearer\tsecret','Bearer \ud800','Bearer\u2003secret']:
            self.compare(server.bearer_token,value)
        for codepoint in range(0x3100):
            char=chr(codepoint)
            if char.isspace(): self.compare(server.bearer_token,'Bearer '+char+'secret'+char)

    def test_all_byte_values_match_exact_native_secret_policy(self):
        for value in range(256):
            self.compare(server.decoded_exact_header_secret,bytes([value]))
            self.compare(server.decoded_exact_header_secret,b'a'+bytes([value])+b'b')

    def test_duplicate_mixed_and_url_credentials(self):
        items=[(b'X-AgentsDock-Token',b'secret'),(b'x-zenithdock-token',b'secret'),
               (b'x-agentsdock-token',b' secret'),(b'x-agentsdock-token',b'secret\x1c'),
               (b'authorization',b'Bearer secret'),(b'cookie',b''),(b'accept',b'application/json')]
        with patch.object(server,'AGENT_TOKEN','secret'):
            for size in range(3):
                for headers in itertools.product(items,repeat=size):
                    for query in ({},{'token':'secret'}):
                        request=SimpleNamespace(scope={'headers':list(headers)},query_params=query)
                        self.compare(server.request_exact_native_token_header_authorized,request)
            allowed=SimpleNamespace(scope={'headers':[(b'x-agentsdock-token',b'secret')]},query_params={})
            self.assertTrue(self.compare(server.request_exact_native_token_header_authorized,allowed))
            with patch.object(server,'AGENT_TOKEN',''):
                self.assertFalse(self.compare(server.request_exact_native_token_header_authorized,allowed))
