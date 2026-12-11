"""Isolated native Codex protocol/transport comparison; no model turn or UI.

Requires explicitly supplied driver and Codex executable paths. Every provider
process receives only a disposable HOME/CODEX_HOME and a minimal environment.
This is not live provider content, cancellation or app acceptance.
"""
from __future__ import annotations

import argparse
import asyncio
import json
import os
from pathlib import Path
import statistics
import tempfile
import time

from codex_app_server import CodexAppServerClient


class Driver:
    def __init__(self, process: asyncio.subprocess.Process) -> None:
        self.process = process

    @classmethod
    async def start(cls, driver: Path, executable: Path, cwd: Path, env: dict[str, str], *, options: dict | None = None):
        process = await asyncio.create_subprocess_exec(
            str(driver), stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE, env={"PATH": "/usr/bin:/bin", "HOME": str(cwd)},
            limit=16 * 1024 * 1024,
        )
        client = cls(process)
        try:
            result = await client.op({"executable": str(executable), "cwd": str(cwd),
                                      "environment": env, "timeout_ms": 10000, **(options or {})})
            assert isinstance(result.get("initialized"), dict), result
            return client
        except BaseException:
            await client.close()
            raise

    async def op(self, op: dict) -> dict:
        self.process.stdin.write(json.dumps(op, separators=(",", ":")).encode() + b"\n")
        await self.process.stdin.drain()
        line = await asyncio.wait_for(self.process.stdout.readline(), 15)
        if not line:
            # Never include provider stderr/payloads in the public summary.
            raise RuntimeError("native transport driver ended without its receipt")
        return json.loads(line)

    async def request(self, method: str, params: dict) -> dict:
        result = await self.op({"method": method, "params": params})
        assert "result" in result, result
        return result["result"]

    async def close(self) -> None:
        self.process.stdin.close()
        # Drain receipts/diagnostics while waiting, including a failed caller's
        # unread bulk result. A full pipe must not make owned shutdown hang.
        drains = asyncio.gather(self.process.stdout.read(), self.process.stderr.read(), self.process.wait())
        try:
            await asyncio.wait_for(asyncio.shield(drains), 5)
        except asyncio.TimeoutError:
            if self.process.returncode is None:
                self.process.kill()
            await drains


async def exercise(options) -> None:
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="native-codex-protocol-") as directory:
        root = Path(directory)
        home = root / "home"
        home.mkdir()
        codex_home = home / ".codex"
        codex_home.mkdir()
        (codex_home / "config.toml").write_text("[analytics]\nenabled = false\n")
        env = {"HOME": str(home), "CODEX_HOME": str(codex_home), "PATH": "/usr/bin:/bin",
               "XDG_CONFIG_HOME": str(root / "config"), "XDG_CACHE_HOME": str(root / "cache")}
        report = {"scope": "isolated native Codex stdio; no provider turn or desktop cutover",
                  "samples": [], "thread_lifecycle": []}
        configs = []
        # Alternate order to reduce one-sided startup/cache bias. Every client
        # has one process generation and the same explicit environment/config.
        for round_number in range(3):
            for runtime in (("python", "rust") if round_number % 2 else ("rust", "python")):
                started = time.perf_counter_ns()
                if runtime == "rust":
                    client = await Driver.start(options.driver, options.codex, root, env)
                else:
                    client = CodexAppServerClient(str(options.codex), cwd=str(root), env_factory=lambda: env.copy(), request_timeout=10)
                    await client.start()
                startup_ns = time.perf_counter_ns() - started
                try:
                    config = await client.request("config/read", {"includeLayers": False, "cwd": str(root)})
                    configs.append(config)
                    # Use native ephemeral threads; never send turn/start or
                    # consume credentials from the user's Codex home.
                    if round_number == 0:
                        thread = await client.request("thread/start", {"cwd": str(root), "ephemeral": True,
                            "approvalPolicy": "never", "sandbox": "read-only"})
                        thread_id = thread["thread"]["id"]
                        assert isinstance(thread_id, str) and thread_id
                        await client.request("thread/unsubscribe", {"threadId": thread_id})
                        report["thread_lifecycle"].append({"runtime": runtime, "created": True, "unsubscribed": True})
                    if runtime == "rust":
                        result = await client.op({"op": "batch", "method": "config/read", "params": {"includeLayers": False, "cwd": str(root)}, "count": options.count, "expected": config})
                        assert result["equal"] and result["count"] == options.count
                        elapsed_ns = result["duration_ns"]
                    else:
                        started = time.perf_counter_ns()
                        for _ in range(options.count):
                            assert await client.request("config/read", {"includeLayers": False, "cwd": str(root)}) == config
                        elapsed_ns = time.perf_counter_ns() - started
                    report["samples"].append({"runtime": runtime, "startup_ms": startup_ns / 1e6,
                        "roundtrip_us": elapsed_ns / options.count / 1000})
                finally:
                    await client.close()
        assert all(config == configs[0] for config in configs), "runtime config/read contract differed"
        report["equal_config_receipts"] = True
        report["median_roundtrip_us"] = {runtime: statistics.median(sample["roundtrip_us"] for sample in report["samples"] if sample["runtime"] == runtime) for runtime in ("python", "rust")}
        print(json.dumps(report, indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", required=True, type=Path)
    parser.add_argument("--codex", required=True, type=Path)
    parser.add_argument("--count", type=int, default=100)
    args = parser.parse_args()
    assert 1 <= args.count <= 100000
    asyncio.run(exercise(args))
