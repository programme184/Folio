"""Real native subprocess protocol differentials; no LLM/provider UI parity."""
import asyncio
import os
from pathlib import Path
import tempfile
import unittest

from codex_app_server import CodexAppServerClient, CodexAppServerTimeout
from server.tests.manual_native_codex_transport import Driver

DRIVER = os.environ.get("AGENTSDOCK_NATIVE_CODEX_DRIVER")
FIXTURE = os.environ.get("AGENTSDOCK_NATIVE_CODEX_FIXTURE")


@unittest.skipUnless(DRIVER and FIXTURE, "native Codex transport fixture not built")
class NativeCodexTransportTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="native-codex-contract-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.env = {"HOME": str(self.root), "PATH": "/nonexistent", "AGENTSDOCK_CODEX_RPC_FIXTURE": "1"}
        self.python = CodexAppServerClient(FIXTURE, cwd=str(self.root), env_factory=lambda: self.env.copy(), request_timeout=2)
        await self.python.start()
        self.addAsyncCleanup(self.python.close)
        self.native = await Driver.start(Path(DRIVER), Path(FIXTURE), self.root, self.env)
        self.addAsyncCleanup(self.native.close)

    async def test_native_frames_scopes_watermark_and_default_approval_match(self):
        # Integer payloads and literal private-codec-looking keys must stay JSON
        # values, without Python or serde internal representation leakage.
        payload = {"integer": 2**70, "nested": [{"$serde_json::private::Number": "17", "text": "你好"}]}
        self.assertEqual(await self.native.request("echo", payload), await self.python.request("echo", payload))
        self.assertEqual(await self.native.request("environment", {}), self.env)
        python_sub = self.python.subscribe_thread("a")
        await self.native.op({"op": "subscribe", "name": "a", "thread": "a"})
        events = [
            {"method": "item/reasoning/textDelta", "params": {"threadId": "a", "turnId": "t", "delta": "reasoning"}},
            {"method": "item/agentMessage/delta", "params": {"threadId": "b", "turnId": "t", "delta": "peer"}},
            {"method": "item/agentMessage/delta", "params": {"threadId": "a", "turnId": "t", "delta": "answer"}},
        ]
        await self.python.request("emit", {"events": events})
        native_reply = await self.native.op({"method": "emit", "params": {"events": events}, "boundary": "a"})
        self.assertEqual(native_reply["watermark"], 2)
        for _ in range(2):
            sequence, expected = await python_sub.next_notification_with_sequence(timeout=2)
            actual = await self.native.op({"op": "next", "name": "a"})
            self.assertEqual(actual, {"sequence": sequence, "notification": expected})
        python_all = self.python.subscribe()
        await self.native.op({"op": "subscribe", "name": "all"})
        params = {"method": "item/permissions/requestApproval"}
        await self.python.request("approve", params)
        await self.native.request("approve", params)
        expected = await python_all.next_notification(timeout=2)
        actual = await self.native.op({"op": "next", "name": "all"})
        self.assertEqual(actual["notification"], expected)

    async def test_sent_timeout_never_claims_safe_replay_and_transport_stays_usable(self):
        with self.assertRaises(CodexAppServerTimeout) as caught:
            await self.python.request("hang", {}, timeout=0.03)
        actual = await self.native.op({"method": "hang", "params": {}, "timeout_ms": 30})
        self.assertTrue(caught.exception.request_sent)
        self.assertEqual(actual["request_sent"], caught.exception.request_sent)
        self.assertEqual(actual["safe_to_retry"], caught.exception.safe_to_retry)
        self.assertEqual(await self.native.request("echo", {"after": True}), await self.python.request("echo", {"after": True}))
