"""Differential native auth tests keep ordinary and privileged realms distinct."""
import importlib.util
import itertools
import os
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import agent_server as server


@unittest.skipUnless(importlib.util.find_spec('_agentsdock_journal_scan'), 'native extension not built')
class RustIdentityTests(unittest.TestCase):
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
