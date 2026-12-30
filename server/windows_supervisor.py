"""Own the packaged local server only while its Folio desktop pipe is open."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import threading
import time


def worker_environment():
    env = {**os.environ, "FOLIO_MANAGED_SERVER": "worker"}
    if "CODEX_BIN" in env or shutil.which("codex.exe"):
        return env
    resolver = Path(sys.executable).with_name("folio-codex-path.exe")
    try:
        result = subprocess.run(
            [str(resolver)], check=True, stdout=subprocess.PIPE, stdin=subprocess.DEVNULL,
            encoding="utf-8", timeout=2, creationflags=subprocess.CREATE_NO_WINDOW,
            env={key: env[key] for key in ("LOCALAPPDATA", "SYSTEMROOT") if key in env},
        )
        cli = Path(result.stdout.strip())
        if cli.is_absolute() and cli.name == "codex.exe" and cli.is_file():
            env["CODEX_BIN"] = str(cli)
            env["PATH"] = str(cli.parent) + os.pathsep + env.get("PATH", "")
    except (OSError, subprocess.SubprocessError, UnicodeError):
        # Older packages and machines without Desktop can still use other agents.
        pass
    return env


def supervise(command, desktop):
    stopped = threading.Event()

    def watch_desktop():
        try:
            desktop.read(1)
        finally:
            stopped.set()

    threading.Thread(target=watch_desktop, daemon=True).start()
    failures = 0
    while not stopped.is_set():
        started = time.monotonic()
        # Forward desktop disconnect via a fresh pipe. If the supervisor
        # itself exits, Windows closes the writer and the child also stops.
        with subprocess.Popen(command, stdin=subprocess.PIPE,
                              env=worker_environment(),
                              creationflags=subprocess.CREATE_NO_WINDOW) as child:
            while child.poll() is None:
                if stopped.wait(0.15):
                    child.stdin.close()
                    return child.wait()
            if child.returncode == 0 or stopped.is_set():
                return child.returncode
            if time.monotonic() - started >= 120:
                failures = 0
            if failures >= 3:
                return child.returncode
        stopped.wait(2 ** failures)
        failures += 1
    return 0


def main():
    return supervise([sys.executable, "-X", "utf8", "-B", *sys.argv], sys.stdin.buffer)
