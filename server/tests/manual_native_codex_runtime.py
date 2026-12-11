"""Exercise typed Rust thread/paused-goal APIs against isolated real Codex.

No model turn, existing credentials, app instance or deployed server is used.
This does not accept native turn content/interrupt or desktop integration.
"""
import argparse
import asyncio
import json
import os
from pathlib import Path
import tempfile

from server.tests.manual_native_codex_transport import Driver


async def exercise(options):
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="native-codex-runtime-") as directory:
        root = Path(directory)
        home = root / "home"
        home.mkdir()
        codex_home = home / ".codex"
        codex_home.mkdir()
        (codex_home / "config.toml").write_text('cli_auth_credentials_store = "ephemeral"\n[analytics]\nenabled = false\n[features]\ngoals = true\n')
        environment = {"HOME": str(home), "CODEX_HOME": str(codex_home), "PATH": "/usr/bin:/bin",
                       "XDG_CONFIG_HOME": str(root / "config"), "XDG_CACHE_HOME": str(root / "cache")}
        client = await Driver.start(options.driver, options.codex, root, environment)
        async def op(**operation):
            result = await client.op(operation)
            if "result" not in result:
                # No provider diagnostics/credentials belong in the receipt.
                raise RuntimeError(f"typed native operation {operation['op']} failed: {result.get('kind')}")
            return result["result"]
        try:
            ephemeral = await op(op="thread_start", params={"cwd": str(root), "approvalPolicy": "never", "sandbox": "read-only", "ephemeral": True})
            rejected = await client.op({"op": "goal_set", "thread": ephemeral, "params": {"objective": "Isolated negative contract", "status": "paused"}})
            assert rejected.get("kind") == "Rejected" and rejected["request_sent"]
            await op(op="thread_unsubscribe", thread=ephemeral)
            thread = await op(op="thread_start", params={"cwd": str(root), "approvalPolicy": "never", "sandbox": "read-only", "ephemeral": False})
            assert isinstance(thread, str) and thread
            assert await op(op="loaded", thread=thread)
            goal = await op(op="goal_set", thread=thread, params={"objective": "Isolated native protocol acceptance", "status": "paused", "tokenBudget": None})
            assert goal["threadId"] == thread and goal["status"] == "paused"
            observed = await op(op="goal_get", thread=thread)
            assert observed["objective"] == goal["objective"] and observed["status"] == "paused"
            await client.close()
            client = await Driver.start(options.driver, options.codex, root, environment)
            observed = await op(op="goal_get", thread=thread)
            assert observed["objective"] == goal["objective"] and observed["status"] == "paused"
            assert await op(op="goal_clear", thread=thread)
            assert await op(op="goal_get", thread=thread) is None
            status = await op(op="thread_unsubscribe", thread=thread)
            assert status in {"unsubscribed", "notLoaded", "notSubscribed"}
            assert not await op(op="loaded", thread=thread)
            print(json.dumps({"scope": "isolated real native Codex; no model turn or desktop cutover",
                              "thread_created": True, "ephemeral_goal_rejected": True,
                              "paused_goal_set_restart_get_clear": True,
                              "unsubscribed": True, "existing_credentials_loaded": False}))
        finally:
            await client.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--codex", type=Path, required=True)
    asyncio.run(exercise(parser.parse_args()))
