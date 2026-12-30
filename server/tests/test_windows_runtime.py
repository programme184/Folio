"""Native Windows integration tests with disposable service and chat state."""
import os
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest.mock import patch


@unittest.skipUnless(os.name == "nt", "Windows runtime only")
class WindowsRuntimeTests(unittest.TestCase):
    def test_codex_desktop_worker_only_fallback(self):
        import windows_supervisor as supervisor
        from subprocess import CompletedProcess

        cli = self.root / "Desktop CLI" / "codex.exe"
        cli.parent.mkdir()
        cli.touch()
        with patch.dict(os.environ, {"PATH": "original"}, clear=True), \
                patch.object(supervisor.shutil, "which", return_value=None) as which, \
                patch.object(supervisor.subprocess, "run") as run:
            run.return_value = CompletedProcess([], 0, str(cli) + "\n")
            worker = supervisor.worker_environment()
            self.assertEqual(worker["CODEX_BIN"], str(cli))
            self.assertEqual(worker["PATH"], str(cli.parent) + ";original")
            self.assertNotIn("CODEX_BIN", os.environ)
            run.side_effect = FileNotFoundError()
            self.assertNotIn("CODEX_BIN", supervisor.worker_environment())
            which.return_value = "installed"
            self.assertEqual(supervisor.worker_environment()["PATH"], "original")
            which.return_value = None
            os.environ["CODEX_BIN"] = "configured"
            self.assertEqual(supervisor.worker_environment()["CODEX_BIN"], "configured")
            self.assertEqual(run.call_count, 2)

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_turn_receipt_can_be_created_and_replaced(self):
        import json
        import agent_server as server
        path = self.root / "turn-receipts" / "request.json"
        for status in ("pending", "completed"):
            server.write_turn_receipt(path, {"status": status})
            self.assertEqual(json.loads(path.read_text()), {"status": status})
            self.assertFalse(path.with_suffix(".tmp").exists())

    def test_process_crash_and_desktop_shutdown(self):
        import windows_supervisor
        path = self.root / "starts"
        code = """import sys
from pathlib import Path
path = Path(sys.argv[1])
first = not path.exists()
with path.open('a') as stream:
    stream.write('x')
if first:
    sys.exit(2)
sys.stdin.buffer.read(1)
"""

        class Desktop:
            def read(self, _):
                for _ in range(120):
                    if path.exists() and path.read_text() == "xx":
                        break
                    time.sleep(0.05)

        self.assertEqual(windows_supervisor.supervise([sys.executable, "-c", code, str(path)], Desktop()), 0)
        self.assertEqual(path.read_text(), "xx")

    def test_database_reopen_and_exclusive_lease(self):
        from agentsdock_team_hub.store import HubStore
        import windows_workspace as win
        private = self.root / "private"
        win.create_private_directory(private)
        hub = private / "hub"
        first = HubStore(hub)
        self.assertEqual(first.hub_id, HubStore(hub).hub_id)
        fd = HubStore.acquire_managed_runtime_lease(hub)
        try:
            with self.assertRaisesRegex(RuntimeError, "already active"):
                HubStore.acquire_managed_runtime_lease(hub)
        finally:
            HubStore.release_managed_runtime_lease(fd)
        HubStore.release_managed_runtime_lease(HubStore.acquire_managed_runtime_lease(hub))

    def test_private_files_reject_extra_links(self):
        from agentsdock_team_hub.security import create_secret_file, read_secret_file, validate_tls_files
        import windows_workspace as win
        private = self.root / "private"
        win.create_private_directory(private)
        key = private / "test-key"
        create_secret_file(key, b"x" * 32)
        self.assertEqual(read_secret_file(key), b"x" * 32)
        cert = private / "test-cert"
        cert.write_bytes(b"public")
        validate_tls_files(cert, key)
        os.link(key, private / "alias")
        with self.assertRaises(PermissionError):
            read_secret_file(key)
        with self.assertRaises(PermissionError):
            validate_tls_files(cert, key)

    def test_terminal_detach_keeps_shell_and_excludes_token(self):
        import agent_server as server
        sid = "windows-terminal-test"
        with patch.dict(server.STORE.sessions, {sid: {"id": sid, "cwd": str(self.root)}}), \
                patch.dict(os.environ, {"AGENTSDOCK_AGENT_TOKEN": "synthetic"}):
            try:
                first = server.ensure_terminal_session(sid)
                client, fd, _ = server.spawn_terminal_client(sid, None, 100, 35)
                server.stop_terminal_client(client, fd)
                self.assertEqual(server.ensure_terminal_session(sid)["pane_pid"], first["pane_pid"])
                server.send_terminal_input(sid, "if (!$env:AGENTSDOCK_AGENT_TOKEN) { Write-Output (137 * 114) }")
                for _ in range(100):
                    if "15618" in server.terminal_snapshot(sid)["text"]:
                        break
                    time.sleep(0.1)
                self.assertIn("15618", server.terminal_snapshot(sid)["text"])
                self.assertEqual(len(server.terminal_action(sid, "new-window")["windows"]), 2)
                self.assertEqual(len(server.terminal_action(sid, "kill-window", "1")["windows"]), 1)
            finally:
                server.kill_terminal_session(sid)
            self.assertFalse(server.terminal_snapshot(sid)["exists"])
