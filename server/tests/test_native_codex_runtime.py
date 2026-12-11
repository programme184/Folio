"""Typed native ownership vs maintained client across a real Rust stdio peer.

Synthetic protocol events do not accept live provider/desktop content parity.
"""
import os
from pathlib import Path
import tempfile
import unittest

from codex_app_server import CodexAppServerClient
from server.tests.manual_native_codex_transport import Driver

DRIVER = os.environ.get("AGENTSDOCK_NATIVE_CODEX_RUNTIME_DRIVER")
FIXTURE = os.environ.get("AGENTSDOCK_NATIVE_CODEX_FIXTURE")


@unittest.skipUnless(DRIVER and FIXTURE, "native Codex ownership harness not built")
class NativeCodexRuntimeTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="native-codex-ownership-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        env = {"HOME": str(self.root), "PATH": "/nonexistent", "AGENTSDOCK_CODEX_RPC_FIXTURE": "1"}
        self.python = CodexAppServerClient(FIXTURE, cwd=str(self.root), env_factory=lambda: env.copy(), request_timeout=2)
        await self.python.start()
        self.addAsyncCleanup(self.python.close)
        self.native = await Driver.start(Path(DRIVER), Path(FIXTURE), self.root, env)
        self.addAsyncCleanup(self.native.close)

    async def op(self, **operation):
        result = await self.native.op(operation)
        self.assertIn("result", result)
        return result["result"]

    async def configure(self, method, plan):
        params = {"method": method, "plan": plan}
        await self.python.request("fixture/configure", params)
        await self.native.request("fixture/configure", params)

    async def test_thread_and_goal_fields_match_without_provider_state_translation(self):
        params = {"cwd": str(self.root)}
        expected = await self.python.start_thread(params)
        actual = await self.op(op="thread_start", params=params)
        self.assertEqual(actual, expected)
        self.assertEqual(await self.op(op="cached_name", thread=actual), self.python.cached_thread_name(expected))
        self.assertEqual(await self.op(op="thread_read", thread=actual), await self.python.read_thread(expected))
        for patch in ({"objective": "Native goal", "status": "paused", "tokenBudget": 2**80}, {"tokenBudget": None}):
            kwargs = {"objective": patch["objective"], "status": patch["status"]} if "objective" in patch else {}
            expected_goal = await self.python.set_thread_goal(expected, token_budget=patch["tokenBudget"], **kwargs)
            self.assertEqual(await self.op(op="goal_set", thread=actual, params=patch), expected_goal)
        self.assertEqual(await self.op(op="goal_get", thread=actual), await self.python.get_thread_goal(expected))
        self.assertEqual(await self.op(op="goal_clear", thread=actual), await self.python.clear_thread_goal(expected))
        self.assertEqual(await self.op(op="thread_unsubscribe", thread=actual), await self.python.unsubscribe_thread(expected))

    async def test_receive_order_and_retained_continuation_match_the_native_client(self):
        def event(method, turn):
            return {"method": method, "params": {"threadId": "a", "turnId": turn, "delta": method}}
        await self.configure("turn/start", {"turn": "A", "events": [event("turn/started", "A"), event("item/reasoning/textDelta", "A"), event("turn/completed", "A"), event("turn/started", "B")]})
        turn = await self.python.start_turn("a", [{"type": "text", "text": "explicit input"}], retain_thread_stream=True)
        self.addAsyncCleanup(turn.close)
        await self.op(op="begin_turn", thread="a", input=[{"type": "text", "text": "explicit input"}], retained=True)
        state = await self.op(op="accept_turn")
        self.assertEqual((state["initial_turn_id"], state["turn_id"], state["completed"]), (turn.initial_turn_id, turn.turn_id, turn._completed))
        for _ in range(4):
            sequence, expected = await turn.next_notification_with_sequence(timeout=2)
            self.assertEqual(await self.op(op="turn_next"), {"sequence": sequence, "notification": expected})
        events = [event("turn/completed", "B")]
        await self.python.request("emit", {"events": events})
        await self.native.request("emit", {"events": events})
        await self.configure("turn/start", {"turn": "C", "events": [event("turn/started", "C"), event("turn/completed", "C"), event("turn/started", "D")]})
        expected_id = await turn.continue_after_subagents(before_send=lambda: True, client_user_message_id="generated", responsesapi_client_metadata={"owner": "explicit"})
        self.assertEqual(await self.op(op="turn_continue", message_id="generated", metadata={"owner": "explicit"}), expected_id)
        state = await self.op(op="turn_snapshot")
        self.assertEqual((state["initial_turn_id"], state["turn_id"], state["completed"]), (turn.initial_turn_id, turn.turn_id, turn._completed))
        await turn.interrupt()
        await self.op(op="turn_interrupt")
        for client in (self.python, self.native):
            calls = (await client.request("fixture/calls", {}))["calls"]
            self.assertEqual([call["params"] for call in calls if call["method"] == "turn/interrupt"], [{"threadId": "a", "turnId": "D"}])

    async def test_empty_acknowledgements_preserve_unknown_server_fields(self):
        await self.configure("thread/compact/start", {"result": {"future": {"retained": True}}})
        self.assertIsNone(await self.python.compact_thread("a"))
        self.assertEqual(await self.op(op="thread_compact", thread="a"), {})
        await self.configure("thread/delete", {"result": {"future": {"retained": True}}})
        self.assertIsNone(await self.python.delete_thread("a"))
        self.assertEqual(await self.op(op="thread_delete", thread="a"), {})
