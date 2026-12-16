"""Owned source run pump over real stdio/private storage; synthetic native peer."""
import asyncio
import json
from pathlib import Path
import tempfile
import time
import unittest

from server.tests import test_native_codex_manager as manager


def frame(method, **params):
    return {'method': method, 'params': {'threadId': 'native-thread-1', **params}}


@unittest.skipUnless(manager.DRIVER and manager.FIXTURE, 'native manager driver/peer not built')
class NativeRunTests(unittest.IsolatedAsyncioTestCase):
    setUp = manager.NativeManagerTests.setUp
    start = manager.NativeManagerTests.start
    seed = manager.NativeManagerTests.seed
    acquire = manager.NativeManagerTests.acquire

    async def setup_run(self, root, events, **plan):
        client = await self.start(root)
        await self.seed(client)
        await self.acquire(client)
        await client.op({'method': 'fixture/configure', 'params': {
            'method': 'turn/start', 'plan': {'events': events, **plan}}})
        return client

    async def begin(self, client):
        result = await client.op({'op': 'begin_projected_turn', 'name': 'run',
                                  'input': [{'type': 'text', 'text': 'synthetic prompt'}]})
        self.assertIn('result', result)

    async def wait_native_start(self, client):
        for _ in range(100):
            calls = (await client.op({'method': 'fixture/calls'}))['result']['calls']
            if any(call['method'] == 'turn/start' for call in calls):
                return
            await asyncio.sleep(.01)
        self.fail('native turn was not delivered')

    async def test_terminal_before_missing_start_ack_completes_and_reuses_thread(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            events = [frame('turn/started', turn={'id': 'native-turn-1'}),
                      frame('item/completed', turnId='native-turn-1', item={
                          'type': 'agentMessage', 'id': 'answer', 'phase': 'final_answer', 'text': 'Native answer'}),
                      frame('turn/completed', turn={'id': 'native-turn-1', 'status': 'completed'})]
            client = await self.setup_run(root, events, no_response=True)
            await self.begin(client)
            result = (await client.op({'op': 'finish_owned', 'name': 'run'}))['result']
            self.assertEqual(result['terminal']['result_text'], 'Native answer')
            self.assertEqual(result['terminal']['status'], 'completed')
            self.assertEqual(result['thread'], 'native-thread-1')
            records = [json.loads(line) for line in (root/'sessions/chat/events.jsonl').read_text().splitlines()]
            self.assertEqual([event['text'] for event in records], ['Native answer'])
            self.assertTrue(all(not event['ts'].startswith('2030-') for event in records))
            # A second native turn uses the original durable thread. The first
            # missing RPC ACK is never permission to replay its input.
            await client.op({'method': 'fixture/configure', 'params': {
                'method': 'turn/start', 'plan': {'events': [
                    frame('turn/started', turn={'id': 'native-turn-2'}),
                    frame('turn/completed', turn={'id': 'native-turn-2', 'status': 'completed'})]}}})
            await self.begin(client)
            self.assertIn('result', await client.op({'op': 'finish_owned', 'name': 'run'}))
            calls = (await client.op({'method': 'fixture/calls'}))['result']['calls']
            self.assertEqual(sum(call['method'] == 'turn/start' for call in calls), 2)
            self.assertEqual(sum(call['method'] == 'thread/start' for call in calls), 1)

    async def test_stop_consumes_partial_thinking_before_interrupt_ack(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.setup_run(root, [
                frame('turn/started', turn={'id': 'native-turn-1'}),
                frame('item/reasoning/summaryTextDelta', turnId='native-turn-1', itemId='thinking',
                      summaryIndex=0, delta='Partial native thinking')], no_response=True)
            await client.op({'method': 'fixture/configure', 'params': {
                'method': 'turn/interrupt', 'plan': {'no_response': True, 'events': [
                    frame('turn/completed', turn={'id': 'native-turn-1', 'status': 'interrupted'})]}}})
            await self.begin(client)
            await self.wait_native_start(client)
            await client.op({'op': 'stop_projected_turn', 'name': 'run'})
            await client.op({'op': 'stop_projected_turn', 'name': 'run'})
            result = (await client.op({'op': 'finish_owned', 'name': 'run'}))['result']
            self.assertTrue(result['terminal']['stopped'])
            records = [json.loads(line) for line in (root/'sessions/chat/events.jsonl').read_text().splitlines()]
            self.assertEqual(records[0]['text'], 'Partial native thinking')
            self.assertTrue(records[0]['partial'])
            self.assertEqual(records[0]['reasoning_after_seq'], 0)
            calls = (await client.op({'method': 'fixture/calls'}))['result']['calls']
            interrupts = [call for call in calls if call['method'] == 'turn/interrupt']
            self.assertEqual(len(interrupts), 1)
            self.assertEqual(interrupts[0]['params'], {'threadId': 'native-thread-1', 'turnId': 'native-turn-1'})

    async def test_dropped_waiter_does_not_cancel_run_and_shutdown_joins_stop(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.setup_run(root, [frame('turn/started', turn={'id': 'native-turn-1'})])
            await client.op({'method': 'fixture/configure', 'params': {
                'method': 'turn/interrupt', 'plan': {'events': [
                    frame('turn/completed', turn={'id': 'native-turn-1', 'status': 'interrupted'})]}}})
            await self.begin(client)
            await self.wait_native_start(client)
            await client.op({'op': 'drop_owned', 'name': 'run'})
            await client.op({'op': 'begin_close'})
            self.assertIn('result', await client.op({'op': 'manager_close'}))
            self.assertEqual((await self.acquire(client))['error']['status'], 503)

    async def test_unresponsive_native_stop_does_not_deadlock_manager_shutdown(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.setup_run(root, [frame('turn/started', turn={'id': 'native-turn-1'})])
            await client.op({'method': 'fixture/configure', 'params': {
                'method': 'turn/interrupt', 'plan': {'no_response': True}}})
            await self.begin(client)
            await self.wait_native_start(client)
            started = time.monotonic()
            self.assertIn('result', await client.op({'op': 'manager_close'}))
            self.assertLess(time.monotonic() - started, 10)
            result = await client.op({'op': 'finish_owned', 'name': 'run'})
            self.assertEqual(result['error']['status'], 503)
            self.assertIn('recovery', result['error']['message'])

    async def test_definite_rejection_allows_new_turn_without_new_thread(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.setup_run(root, [], error={'code': -32602, 'message': 'synthetic rejection'})
            await self.begin(client)
            self.assertEqual((await client.op({'op': 'finish_owned', 'name': 'run'}))['error']['status'], 503)
            await client.op({'method': 'fixture/configure', 'params': {
                'method': 'turn/start', 'plan': {'events': [
                    frame('turn/started', turn={'id': 'native-turn-2'}),
                    frame('turn/completed', turn={'id': 'native-turn-2', 'status': 'completed'})]}}})
            await self.begin(client)
            self.assertIn('result', await client.op({'op': 'finish_owned', 'name': 'run'}))
            calls = (await client.op({'method': 'fixture/calls'}))['result']['calls']
            self.assertEqual(sum(call['method'] == 'thread/start' for call in calls), 1)

    async def test_uncertain_stream_failure_does_not_allow_another_native_send(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.setup_run(root, [
                frame('turn/started', turn={'id': 'native-turn-1'}),
                frame('item/completed', turnId='native-turn-1', itemId='expected', item={
                    'type': 'agentMessage', 'id': 'foreign', 'text': 'Unproven text'})])
            await self.begin(client)
            self.assertEqual((await client.op({'op': 'finish_owned', 'name': 'run'}))['error']['status'], 503)
            await self.begin(client)
            self.assertEqual((await client.op({'op': 'finish_owned', 'name': 'run'}))['error']['status'], 503)
            calls = (await client.op({'method': 'fixture/calls'}))['result']['calls']
            self.assertEqual(sum(call['method'] == 'turn/start' for call in calls), 1)
            self.assertEqual((root/'sessions/chat/events.jsonl').read_text(), '')
