"""Fork protocol differentials over real pipes, not live provider/UI parity."""
import asyncio
import os
from pathlib import Path
import tempfile
import unittest

from codex_app_server import CodexAppServerClient, CodexAppServerTimeout
from server.tests.manual_native_codex_transport import Driver

DRIVER = os.environ.get("AGENTSDOCK_NATIVE_CODEX_RUNTIME_DRIVER")
FIXTURE = os.environ.get("AGENTSDOCK_NATIVE_CODEX_FIXTURE")


@unittest.skipUnless(DRIVER and FIXTURE, "native Codex fork harness not built")
class NativeCodexForkTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="native-codex-forks-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        env = {"HOME": str(self.root), "PATH": "/nonexistent", "AGENTSDOCK_CODEX_RPC_FIXTURE": "1"}
        self.python = CodexAppServerClient(FIXTURE, cwd=str(self.root), env_factory=lambda: env.copy(), lifecycle_timeout=0.1, fork_cleanup_grace=0.25)
        await self.python.start()
        self.addAsyncCleanup(self.python.close)
        self.native = await Driver.start(Path(DRIVER), Path(FIXTURE), self.root, env, options={"lifecycle_timeout_ms": 100, "fork_cleanup_grace_ms": 250})
        self.addAsyncCleanup(self.native.close)
        self.params = {"cwd": str(self.root), "ephemeral": False}

    async def configure(self, method, plan):
        for client in (self.python, self.native):
            await client.request("fixture/configure", {"method": method, "plan": plan})

    async def op(self, **operation):
        result = await self.native.op(operation)
        self.assertIn("result", result)
        return result["result"]

    async def calls(self, client, method):
        return [call["params"] for call in (await client.request("fixture/calls", {}))["calls"] if call["method"] == method]

    async def test_successful_fork_uses_the_same_native_request_and_child_identity(self):
        expected = await self.python.fork_thread("parent", self.params, last_turn_id="completed")
        actual = await self.op(op="thread_fork", thread="parent", params=self.params, last_turn_id="completed")
        self.assertEqual(actual, expected)
        self.assertEqual(await self.calls(self.native, "thread/fork"), await self.calls(self.python, "thread/fork"))
        self.assertEqual(await self.calls(self.native, "thread/delete"), [])

    async def test_timeout_and_failed_cleanup_preserve_the_original_error_and_identity(self):
        await self.configure("thread/fork", {"no_response": True, "child_id": "late-child"})
        await self.configure("thread/delete", {"error": {"code": -32000, "message": "retryable delete failure"}})
        with self.assertRaises(CodexAppServerTimeout) as caught:
            await self.python.fork_thread("parent", self.params)
        actual = (await self.op(op="thread_fork", thread="parent", params=self.params))["fork_failure"]
        self.assertEqual(actual["request_sent"], caught.exception.request_sent)
        self.assertEqual(actual["safe_to_retry"], caught.exception.safe_to_retry)
        self.assertEqual(actual["unretired"], list(caught.exception.unretired_fork_thread_ids))
        self.assertEqual(await self.calls(self.native, "thread/delete"), await self.calls(self.python, "thread/delete"))
        self.assertEqual(await self.op(op="fork_pending"), [{"threadId": "late-child", "sourceThreadId": "parent"}])
        self.assertTrue(await self.op(op="fork_retry", thread="late-child"))

    async def test_cancelled_requests_join_their_cleanup_on_the_exact_connection(self):
        await self.configure("thread/fork", {"no_response": True, "child_id": "cancelled-child"})
        sub = self.python.subscribe()
        task = asyncio.create_task(self.python.fork_thread("parent", self.params))
        while (await sub.next_notification(timeout=2))["method"] != "fixture/fork/received":
            pass
        task.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await task
        await self.op(op="subscribe", name="events")
        await self.op(op="fork_begin", name="fork", thread="parent", params=self.params)
        while (await self.op(op="next_notification", name="events"))["notification"]["method"] != "fixture/fork/received":
            pass
        result = await self.op(op="fork_cancel", name="fork")
        self.assertTrue(result["fork_failure"]["request_sent"])
        self.assertEqual(await self.calls(self.native, "thread/delete"), await self.calls(self.python, "thread/delete"))

    async def test_multiple_candidates_preserve_history_like_the_maintained_client(self):
        import time
        events = [{"method": "thread/started", "params": {"thread": {"id": identity, "forkedFromId": "parent", "cwd": str(self.root), "createdAt": int(time.time())}}} for identity in ("one", "two")]
        await self.configure("thread/fork", {"no_response": True, "events": events})
        with self.assertRaises(CodexAppServerTimeout):
            await self.python.fork_thread("parent", self.params)
        result = await self.op(op="thread_fork", thread="parent", params=self.params)
        self.assertEqual(result["fork_failure"]["unretired"], [])
        self.assertEqual(await self.calls(self.native, "thread/delete"), [])
        self.assertEqual(await self.calls(self.python, "thread/delete"), [])
