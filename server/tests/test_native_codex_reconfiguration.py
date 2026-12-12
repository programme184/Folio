"""Isolated Python/Rust session reconfiguration contract, not app acceptance.

The reference executes the maintained application's actual function with owned
in-memory ports. The candidate uses real Rust processes and sessions.json.
No maintained server, SDK, model, user credentials or application is operated.
"""
import ast
import asyncio
import copy
import itertools
import json
import os
from pathlib import Path
import random
import select
import subprocess
import tempfile
import unittest
from types import SimpleNamespace

import codex_provider as provider

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_SESSION_REGISTRY_DRIVER')
SOURCE = Path(__file__).parents[1] / 'agent_server.py'


def application_functions():
    names = {'replace_codex_provider_settings', 'session_codex_thread_id'}
    nodes = [node for node in ast.parse(SOURCE.read_text()).body
             if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name in names]
    assert len(nodes) == len(names)
    return compile(ast.Module(body=nodes, type_ignores=[]), str(SOURCE), 'exec')


def public(selected):
    if selected is None:
        return None
    return {'credential_id': selected['credential_id'], 'binding': provider.binding(selected),
            'base_url': selected['base_url'], 'model': selected.get('model')}


@unittest.skipUnless(DRIVER and Path(DRIVER).is_file(), 'native registry driver not built')
class NativeCodexReconfigurationTests(unittest.IsolatedAsyncioTestCase):
    @classmethod
    def setUpClass(cls):
        cls.reference = application_functions()

    def start(self, root):
        root.mkdir(mode=0o700, exist_ok=True)
        (root / '.native-registry-fixture').touch(mode=0o600)
        process = subprocess.Popen([DRIVER, str(root)], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   text=True, env={'PATH': '/nonexistent'})
        self.addCleanup(self.stop, process)
        return process

    @staticmethod
    def stop(process):
        if process.poll() is None:
            process.stdin.close()
            process.stdin = None
            try:
                process.communicate(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.communicate(timeout=5)

    def call(self, process, value):
        process.stdin.write(json.dumps(value) + '\n')
        process.stdin.flush()
        self.assertTrue(select.select([process.stdout], [], [], 10)[0], 'native request timed out')
        line = process.stdout.readline()
        self.assertTrue(line, 'native process closed unexpectedly')
        return json.loads(line)

    def snapshot(self, process):
        return self.call(process, {'op': 'snapshot'})['ok']['sessions']

    async def reference_run(self, records, previous, current, backend='codex'):
        events, threads, scheduling, saves = [], [], [], []
        selected = [copy.deepcopy(previous)]

        async def save(**kwargs):
            saves.append(kwargs)

        async def broadcast(sid):
            events.append(sid)

        def update(value):
            selected[0] = copy.deepcopy(value)

        store = SimpleNamespace(sessions=copy.deepcopy(records), _lock=asyncio.Lock(), save=save)
        private = SimpleNamespace(registration=lambda: copy.deepcopy(selected[0]),
                                  retain_current=lambda: None, save=update,
                                  reset=lambda: update(None),
                                  record_thread=lambda thread, scope: threads.append((thread, copy.deepcopy(scope))))
        scope = {'STORE': store, 'CODEX_PROVIDER_STORE': private, 'codex_provider': provider,
                 'asyncio': asyncio, 'DEFAULT_BACKEND': backend, 'BACKEND_CODEX': 'codex',
                 'Any': object, 'schedule_codex_subagent_limit_application': scheduling.append,
                 'broadcast_codex_provider_changed': broadcast}
        exec(self.reference, scope)
        await scope['replace_codex_provider_settings'](current)
        self.assertEqual(saves, [{'durable': True}])
        self.assertEqual(events, scheduling)
        return store.sessions, threads, events

    async def test_replacement_reset_and_pending_overlays_match_actual_application_function(self):
        old = {'credential_id': 'a' * 32, 'base_url': 'https://old.example.invalid/v1', 'model': 'old'}
        choices = [None, {**old, 'credential_id': 'b' * 32},
                   {**old, 'credential_id': 'c' * 32, 'base_url': 'https://new.example.invalid/v1', 'model': 'new'},
                   {**old, 'credential_id': 'd' * 32, 'base_url': 'https://new.example.invalid/v1', 'model': None}]
        seed = random.Random(87120)
        records = {}
        for index in range(160):
            row = {'id': f'chat-{index}', 'codex_provider': seed.choice(['custom', 'default', None]),
                   'codex_provider_revision': seed.choice([None, '', False, 0, 'e' * 32]),
                   'codex_provider_binding': 'retain-unless-legacy', 'model': seed.choice(['model', '', None, 0]),
                   'effort': 'high', 'codex_goal': {'status': seed.choice(['active', 'paused'])},
                   'archived': bool(index % 2), 'backend': seed.choice(['codex', 'claude', ' CODEX ']),
                   'session_id': f'active-{index}', 'codex_thread_id': f' parked-{index} ' if index % 3 else '',
                   '_private_future': {'huge': 2 ** 110, 'retain': [True, None]}}
            pending = seed.choice([None, False, [], {}, {'codex_provider': 'default'},
                                   {'codex_provider': 'custom', 'model': 'pending-model', 'effort': 'low'}])
            if pending is not None:
                row['_codex_provider_pending'] = pending
            records[row['id']] = row
        for previous, current in itertools.product([None, old], choices):
            with self.subTest(previous=previous is not None, current=public(current)), tempfile.TemporaryDirectory() as directory:
                root = Path(directory) / 'state'
                root.mkdir(mode=0o700)
                (root / 'sessions.json').write_text(json.dumps(records))
                expected, threads, changed = await self.reference_run(records, previous, current)
                process = self.start(root)
                if previous:
                    request = {'op': 'pin_codex_provider', 'previous': public(previous), 'transaction': True}
                    pins = self.call(process, request)['ok']['result']
                    self.assertEqual([item['thread'] for item in pins if item['thread']], [v[0] for v in threads])
                    pinned = self.snapshot(process)
                    for sid in records:
                        # Desired selections cannot replace the live SDK owner.
                        self.assertEqual(pinned[sid]['model'], records[sid]['model'])
                    self.assertIn('ok', self.call(process, {'op': 'shutdown'}))
                    self.stop(process)
                    process = self.start(root)
                request = {'op': 'stage_codex_provider', 'previous': public(previous),
                           'current': public(current), 'transaction': True}
                self.assertEqual(self.call(process, request)['ok']['result'], changed)
                self.assertEqual(self.snapshot(process), expected)
                self.assertIn('ok', self.call(process, {'op': 'shutdown'}))
                self.stop(process)
                reopened = self.start(root)
                self.assertEqual(self.snapshot(reopened), expected)

    async def test_sensitive_changes_require_transaction_and_stale_revision_never_partially_pins(self):
        previous = public({'credential_id': 'a' * 32, 'base_url': 'https://old.example.invalid/v1'})
        with tempfile.TemporaryDirectory() as directory:
            process = self.start(Path(directory) / 'state')
            row = {'id': 'legacy', 'codex_provider': 'custom', 'model': 'keep'}
            self.assertIn('ok', self.call(process, {'op': 'insert_prepared', 'session': row}))
            request = {'op': 'pin_codex_provider', 'previous': previous}
            self.assertEqual(self.call(process, request)['error']['status'], 400)
            self.assertEqual(self.call(process, {**request, 'transaction': True, 'expected_revision': 0})['error']['status'], 409)
            self.assertEqual(self.snapshot(process), {'legacy': row})

    async def test_all_busy_reason_combinations_keep_legacy_priority(self):
        keys = ['turn_tasks', 'active_turn', 'maintenance', 'active_goal', 'side_question', 'live_subagents']
        with tempfile.TemporaryDirectory() as directory:
            process = self.start(Path(directory) / 'state')
            for bits in itertools.product([False, True], repeat=6):
                flags = dict(zip(keys, bits))
                active = flags.pop('active_goal')
                expected = next((key for key, bit in zip(keys, bits) if bit), None)
                response = self.call(process, {'op': 'codex_pending_reason', 'activity': flags,
                                              'session': {'codex_goal': {'status': 'active' if active else 'paused'}}})
                self.assertEqual(response, {'ok': expected})
