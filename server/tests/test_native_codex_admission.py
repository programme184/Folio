"""Receipt -> source native run -> durable lifecycle over real process boundaries.

The SDK peer is deterministic; this does not accept public HTTP or desktop use.
"""
import asyncio
import json
from pathlib import Path
import tempfile
import unittest

from server.tests import test_native_codex_runs as runs

frame = runs.frame


@unittest.skipUnless(runs.manager.DRIVER and runs.manager.FIXTURE, 'native manager driver/peer not built')
class NativeAdmissionTests(unittest.IsolatedAsyncioTestCase):
    setUp = runs.NativeRunTests.setUp
    start = runs.NativeRunTests.start
    seed = runs.NativeRunTests.seed
    acquire = runs.NativeRunTests.acquire
    setup_run = runs.NativeRunTests.setup_run
    wait_native_start = runs.NativeRunTests.wait_native_start

    @staticmethod
    def events(root):
        return [json.loads(line) for line in (root/'sessions/chat/events.jsonl').read_text().splitlines()]

    async def begin(self, client, name='first', **options):
        self.assertIn('result', await client.op({'op': 'begin_admitted_turn', 'name': name, **options}))

    async def stop(self, client, name='first', status='interrupted'):
        await client.op({'method': 'fixture/configure', 'params': {
            'method': 'turn/interrupt', 'plan': {'events': [
                frame('turn/completed', turn={'id': 'native-turn-1', 'status': status})]}}})
        await client.op({'op': 'stop_admitted', 'name': name})
        return await client.op({'op': 'finish_admitted', 'name': name})

    async def test_acceptance_returns_while_native_running_and_duplicate_does_not_send_again(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.setup_run(root, [
                frame('turn/started', turn={'id': 'native-turn-1'}),
                frame('item/reasoning/summaryTextDelta', turnId='native-turn-1', itemId='reasoning',
                      summaryIndex=0, delta='Native partial reasoning')], no_response=True)
            await self.begin(client, display={'prompt': 'Displayed prompt', 'file_ids': ['file-one']},
                             metadata={'purpose': 'synthetic_test', 'job_id': 'authorized-fixture-job'})
            accepted = await client.op({'op': 'wait_admitted', 'name': 'first'})
            self.assertEqual(accepted['result'], {'run_id': 'fixture-run', 'queued': False})
            receipt = root/'sessions/chat/turn-receipts/request_1234.json'
            self.assertEqual(json.loads(receipt.read_text())['status'], 'accepted')
            self.assertEqual([event['type'] for event in self.events(root)], ['turn_started'])
            self.assertEqual(self.events(root)[0]['prompt'], 'Displayed prompt')
            self.assertEqual(self.events(root)[0]['file_ids'], ['file-one'])
            self.assertEqual(self.events(root)[0]['provider_thread_id'], 'native-thread-1')
            await self.wait_native_start(client)
            await self.begin(client, 'duplicate')
            self.assertEqual(await client.op({'op': 'wait_admitted', 'name': 'duplicate'}), accepted)
            await self.begin(client, 'conflict', fingerprint='b'*64)
            conflict = await client.op({'op': 'wait_admitted', 'name': 'conflict'})
            self.assertEqual(conflict['error']['status'], 409)
            result = await self.stop(client)
            self.assertTrue(result['result']['application_lifecycle_recorded'])
            events = self.events(root)
            self.assertEqual([event['type'] for event in events], ['turn_started', 'reasoning_summary', 'turn_finished'])
            self.assertEqual([event['seq'] for event in events], [1, 2, 3])
            self.assertEqual(events[1]['reasoning_after_seq'], 1)
            self.assertTrue(events[1]['partial'])
            self.assertTrue(events[-1]['stopped'])
            self.assertIsNone(events[-1]['exit_code'])
            self.assertEqual(events[-1]['purpose'], 'synthetic_test')
            self.assertEqual(events[-1]['job_id'], 'authorized-fixture-job')
            self.assertNotIn('prompt', events[-1])
            calls = (await client.op({'method': 'fixture/calls'}))['result']['calls']
            self.assertEqual(sum(call['method'] == 'turn/start' for call in calls), 1)
            self.assertEqual(next(call for call in calls if call['method'] == 'turn/start')['params']['clientUserMessageId'], 'fixture-run')
            await client.op({'method': 'fixture/configure', 'params': {
                'method': 'turn/start', 'plan': {'events': [
                    frame('turn/started', turn={'id': 'native-turn-2'}),
                    frame('turn/completed', turn={'id': 'native-turn-2', 'status': 'completed'}),
                ]}}})
            await self.begin(client, 'successor', request_id='request_5678', run='successor-run')
            accepted = await client.op({'op': 'wait_admitted', 'name': 'successor'})
            self.assertEqual(accepted['result'], {'run_id': 'successor-run', 'queued': False})
            self.assertIn('result', await client.op({'op': 'finish_admitted', 'name': 'successor'}))

    async def test_native_success_and_failure_record_exact_terminal_order(self):
        for status, error, expected_code in [('completed', None, 0), ('failed', {'message': 'Native failure'}, 1)]:
            with self.subTest(status=status), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                terminal = {'id': 'native-turn-1', 'status': status, 'error': error}
                client = await self.setup_run(root, [
                    frame('turn/started', turn={'id': 'native-turn-1'}),
                    frame('item/completed', turnId='native-turn-1', item={
                        'id': 'answer', 'type': 'agentMessage', 'phase': 'final_answer', 'text': 'Actual native answer'}),
                    frame('turn/completed', turn=terminal)])
                await self.begin(client)
                self.assertIn('result', await client.op({'op': 'wait_admitted', 'name': 'first'}))
                self.assertIn('result', await client.op({'op': 'finish_admitted', 'name': 'first'}))
                events = self.events(root)
                self.assertEqual([event['type'] for event in events], ['turn_started', 'assistant_text'] +
                                 (['error'] if error else []) + ['turn_finished'])
                self.assertEqual(events[-1]['exit_code'], expected_code)
                self.assertEqual(events[-1]['result_text'], 'Actual native answer')
                self.assertEqual(events[-1]['provider_turn_id'], 'native-turn-1')
                self.assertEqual(events[-1]['transport'], 'app-server')
                if error:
                    self.assertEqual(events[-2]['message'], 'Native failure')

    async def test_stop_before_dispatch_can_settle_without_a_native_turn_id(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.setup_run(root, [])
            await self.begin(client, stop_before_launch=True)
            self.assertIn('result', await client.op({'op': 'wait_admitted', 'name': 'first'}))
            settled = await client.op({'op': 'finish_admitted', 'name': 'first'})
            self.assertTrue(settled['result']['terminal']['stopped'])
            start, terminal = self.events(root)
            self.assertEqual(start['type'], 'turn_started')
            self.assertEqual(terminal['type'], 'turn_finished')
            self.assertTrue(terminal['native_dispatch_skipped'])
            self.assertIsNone(terminal['provider_turn_id'])
            calls = (await client.op({'method': 'fixture/calls'}))['result']['calls']
            self.assertFalse(any(call['method'] == 'turn/start' for call in calls))
            await self.begin(client, 'next', request_id='request_5678', run='next-run', stop_before_launch=True)
            self.assertIn('result', await client.op({'op': 'wait_admitted', 'name': 'next'}))
            self.assertIn('result', await client.op({'op': 'finish_admitted', 'name': 'next'}))

    async def test_lost_http_waiter_retains_native_execution_and_cached_receipt_after_restart(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.setup_run(root, [frame('turn/started', turn={'id': 'native-turn-1'})])
            await self.begin(client)
            await client.op({'op': 'drop_admitted', 'name': 'first'})
            await self.wait_native_start(client)
            await self.begin(client, 'retry')
            accepted = await client.op({'op': 'wait_admitted', 'name': 'retry'})
            self.assertIn('result', accepted)
            self.assertIn('result', await self.stop(client))
            journal = (root/'sessions/chat/events.jsonl').read_bytes()
            await client.close()
            pid_file = root/'new-sdk.pid'
            restarted = await self.start(root, preserve_sessions=True,
                                         environment={'AGENTSDOCK_CODEX_RPC_PID_FILE': str(pid_file)})
            await self.begin(restarted)
            self.assertEqual(await restarted.op({'op': 'wait_admitted', 'name': 'first'}), accepted)
            self.assertFalse(pid_file.exists(), 'accepted receipt must not start another SDK')
            self.assertEqual((root/'sessions/chat/events.jsonl').read_bytes(), journal)

    async def test_corrupt_journal_prevents_prompt_dispatch_and_never_accepts_receipt(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.setup_run(root, [])
            path = root/'sessions/chat/events.jsonl'
            path.parent.mkdir(parents=True, mode=0o700)
            path.write_bytes(b'{"bad":}\n')
            await self.begin(client)
            self.assertEqual((await client.op({'op': 'wait_admitted', 'name': 'first'}))['error']['status'], 503)
            self.assertEqual(path.read_bytes(), b'{"bad":}\n')
            receipt = json.loads((root/'sessions/chat/turn-receipts/request_1234.json').read_text())
            self.assertEqual(receipt['status'], 'pending')
            calls = (await client.op({'method': 'fixture/calls'}))['result']['calls']
            self.assertFalse(any(call['method'] == 'turn/start' for call in calls))

    async def test_native_stream_uncertainty_does_not_fabricate_finished_event_or_repeat_input(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.setup_run(root, [
                frame('turn/started', turn={'id': 'native-turn-1'}),
                frame('item/completed', turnId='native-turn-1', itemId='expected', item={
                    'id': 'foreign', 'type': 'agentMessage', 'text': 'Unproven answer'})])
            await self.begin(client)
            accepted = await client.op({'op': 'wait_admitted', 'name': 'first'})
            self.assertIn('result', accepted)
            self.assertEqual((await client.op({'op': 'finish_admitted', 'name': 'first'}))['error']['status'], 503)
            self.assertEqual([event['type'] for event in self.events(root)], ['turn_started'])
            await self.begin(client, 'retry')
            self.assertEqual(await client.op({'op': 'wait_admitted', 'name': 'retry'}), accepted)
            calls = (await client.op({'method': 'fixture/calls'}))['result']['calls']
            self.assertEqual(sum(call['method'] == 'turn/start' for call in calls), 1)

    async def test_sigkill_after_native_dispatch_recovers_pending_receipt_without_replaying_turn(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            client = await self.setup_run(root, [frame('turn/started', turn={'id': 'native-turn-1'})])
            await self.begin(client, pause_acceptance=True)
            await self.wait_native_start(client)
            receipt = root/'sessions/chat/turn-receipts/request_1234.json'
            self.assertEqual(json.loads(receipt.read_text())['status'], 'pending')
            original = (root/'sessions/chat/events.jsonl').read_bytes()
            self.assertEqual([event['type'] for event in self.events(root)], ['turn_started'])
            client.process.kill()
            await asyncio.wait_for(client.process.communicate(), 5)
            pid_file = root/'restart-sdk.pid'
            restarted = await self.start(root, preserve_sessions=True,
                                         environment={'AGENTSDOCK_CODEX_RPC_PID_FILE': str(pid_file)})
            await self.begin(restarted)
            recovered = await restarted.op({'op': 'wait_admitted', 'name': 'first'})
            self.assertEqual(recovered['result'], {'run_id': 'fixture-run', 'queued': False})
            self.assertEqual(json.loads(receipt.read_text())['status'], 'accepted')
            self.assertFalse(pid_file.exists(), 'recovery must not dispatch another native turn')
            self.assertEqual((root/'sessions/chat/events.jsonl').read_bytes(), original)
            await self.begin(restarted, 'successor', request_id='request_5678', run='successor-run')
            successor = await restarted.op({'op': 'wait_admitted', 'name': 'successor'})
            self.assertEqual(successor['error']['status'], 409)
            self.assertIn('previous native run requires recovery', successor['error']['message'])
            self.assertFalse(pid_file.exists(), 'an unresolved run must fence SDK startup')
            self.assertEqual((root/'sessions/chat/events.jsonl').read_bytes(), original)
