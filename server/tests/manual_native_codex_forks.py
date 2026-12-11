"""Real native Codex history/fork/restart/delete with a loopback model stub.

The actual CLI writes and clones its own native history. Its model backend is
synthetic, not a live model; no desktop/API or thinking-content parity is claimed.
"""
import argparse
import asyncio
import json
import hashlib
import os
from pathlib import Path
import tempfile

from server.tests.manual_native_codex_transport import Driver
from server.tests.native_responses_fixture import ResponsesFixture, KEY, REPLY


def fixture_config(url):
    return ('cli_auth_credentials_store="ephemeral"\nmodel_provider="native_fixture"\nmodel="gpt-5.5"\n'
                  'model_reasoning_effort="low"\nmodel_reasoning_summary="none"\n'
                  '[model_providers.native_fixture]\nname="Local protocol fixture"\n'
                  f'base_url={json.dumps(url)}\nenv_key="NATIVE_FIXTURE_KEY"\n'
                  'requires_openai_auth=false\nwire_api="responses"\nsupports_websockets=false\nrequest_max_retries=0\nstream_max_retries=0\n'
                  '[analytics]\nenabled=false\n[features]\ngoals=true\n[shell_environment_policy]\nexclude=["NATIVE_FIXTURE_KEY"]\n')



async def exercise(options):
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="native-real-fork-") as directory, ResponsesFixture() as provider:
        root = Path(directory)
        home = root / "home"
        codex_home = home / ".codex"
        codex_home.mkdir(parents=True)
        config = fixture_config(provider.url)
        (codex_home / "config.toml").write_text(config)
        env = {"HOME": str(home), "CODEX_HOME": str(codex_home), "PATH": "/usr/bin:/bin", "NATIVE_FIXTURE_KEY": KEY,
               "XDG_CONFIG_HOME": str(root / "config"), "XDG_CACHE_HOME": str(root / "cache")}
        async def start():
            return await Driver.start(options.driver, options.codex, root, env, options={"protected_environment_keys": ["NATIVE_FIXTURE_KEY"]})
        client = await start()
        async def op(**operation):
            result = await client.op(operation)
            if "result" not in result:
                raise RuntimeError(f"native fixture operation failed: {operation['op']} {result.get('kind')}")
            return result["result"]
        try:
            parent = await op(op="thread_start", params={"cwd": str(root), "approvalPolicy": "never", "sandbox": "read-only", "ephemeral": False})
            await op(op="begin_turn", thread=parent, input=[{"type": "text", "text": "Return the deterministic fixture reply."}])
            state = await op(op="accept_turn")
            notifications = []
            while True:
                event = (await op(op="turn_next"))["notification"]
                notifications.append(event)
                if event["method"] == "turn/completed":
                    assert event["params"]["turn"]["status"] == "completed", "native fixture turn did not complete"
                    break
            assert any(event["method"] == "item/agentMessage/delta" and event["params"].get("delta") == REPLY for event in notifications)
            await op(op="turn_close")
            goal = await op(op="goal_set", thread=parent, params={"objective": "Keep the fixture goal paused", "status": "paused", "tokenBudget": None})
            assert goal["status"] == "paused"
            await op(op="subscribe", name="fork-events")
            await op(op="fork_begin", name="abandoned", thread=parent, last_turn_id=state["initial_turn_id"], params={"cwd": str(root), "ephemeral": False, "deferGoalContinuation": True})
            while True:
                event = (await op(op="next_notification", name="fork-events"))["notification"]
                native_thread = event.get("params", {}).get("thread", {})
                if event["method"] == "thread/started" and native_thread.get("forkedFromId") == parent:
                    cancelled_child = native_thread["id"]
                    break
            cancelled = await op(op="fork_cancel", name="abandoned")
            assert "fork_failure" in cancelled and cancelled["fork_failure"]["request_sent"]
            for reference in await op(op="fork_pending"):
                assert reference["threadId"] == cancelled_child
                assert await op(op="fork_retry", thread=cancelled_child)
            unreadable = await client.op({"op": "thread_read", "thread": cancelled_child, "include_turns": True})
            assert unreadable.get("kind") == "Rejected", "cancelled native fork was not retired"
            child = await op(op="thread_fork", thread=parent, last_turn_id=state["initial_turn_id"], params={"cwd": str(root), "ephemeral": False, "excludeTurns": True, "deferGoalContinuation": True})
            assert isinstance(child, str) and child != parent, "native history fork failed"
            observed = await op(op="thread_read", thread=child, include_turns=True)
            assert REPLY in json.dumps(observed), "native fork did not retain its native completed reply"
            path = observed.get("path")
            assert isinstance(path, str), "native persistent fork did not expose its own history path"
            child_path = Path(path)
            child_path.relative_to(root)
            assert child_path.is_file()
            await client.close()
            client = await start()
            observed = await op(op="thread_read", thread=child, include_turns=True)
            assert REPLY in json.dumps(observed), "native fork history did not survive restart"
            source_before = await op(op="thread_read", thread=parent, include_turns=True)
            parent_path = Path(source_before["path"])
            parent_path.relative_to(root)
            parent_digest = hashlib.sha256(parent_path.read_bytes()).digest()
            await op(op="thread_delete", thread=child)
            rejected = await client.op({"op": "thread_read", "thread": child, "include_turns": True})
            assert rejected.get("kind") == "Rejected", "deleted native child remained readable"
            assert not child_path.exists()
            source = await op(op="thread_read", thread=parent, include_turns=True)
            assert REPLY in json.dumps(source), "retiring the child changed its source history"
            assert hashlib.sha256(parent_path.read_bytes()).digest() == parent_digest, "retiring the child rewrote its source history"
            assert provider.requests and all(request.get("stream") for request in provider.requests)
            print(json.dumps({"surface": "real isolated Codex CLI and native history; loopback model stub", "native_turn_completed": True,
                              "forked_at_completed_turn": True, "child_retained_across_restart": True,
                              "cancelled_native_fork_retired": True,
                              "native_child_file_removed_parent_bytes_preserved": True,
                              "child_deleted_source_preserved": True, "model_stub_requests": len(provider.requests),
                              "live_model_or_desktop_parity": False}))
        finally:
            await client.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--codex", type=Path, required=True)
    asyncio.run(exercise(parser.parse_args()))
